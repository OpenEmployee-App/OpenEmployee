use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn executor_expiry_fences_a_late_answer_from_another_replica(pool: sqlx::PgPool) {
    remove_during_follow_up(pool, false).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn forgetting_fences_a_late_answer_from_another_replica(pool: sqlx::PgPool) {
    remove_during_follow_up(pool, true).await;
}

async fn remove_during_follow_up(pool: sqlx::PgPool, forget: bool) {
    let s = Scenario::start(pool.clone()).await;
    let second = sqlx::PgPool::connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let replica = Store::from_pool(second).await.unwrap();
    let shared: Value = s
        .post("handoffs", &s.assignment(1))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let task: Uuid = serde_json::from_value(shared["id"].clone()).unwrap();
    let request = json!({"message":FOLLOW_UP,"request_id":Uuid::new_v4(),"expected_revision":1});
    let pending = tokio::spawn(s.post("messages", &request).send());
    tokio::time::timeout(Duration::from_secs(8), s.script.entered.notified())
        .await
        .unwrap();
    if forget {
        let actor = replica.authenticate(&s.token).await.unwrap();
        replica.forget_assistant(&actor, s.thread).await.unwrap();
    } else {
        sqlx::query("UPDATE assistant_threads SET expires_at=clock_timestamp() WHERE id=$1")
            .bind(s.thread)
            .execute(&pool)
            .await
            .unwrap();
        replica.claim_live().await.unwrap();
    }
    s.script.resume.notify_one();
    let denied = pending.await.unwrap().unwrap();
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    assert!(!denied.text().await.unwrap().contains("payroll lead"));
    assert_eq!(
        s.post("messages", &request).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(s.script.calls.load(Ordering::SeqCst), 2);
    let remaining: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM assistant_threads WHERE id=$1),
            (SELECT count(*) FROM assistant_turns WHERE thread_id=$1),
            (SELECT count(*) FROM assistant_handoffs WHERE thread_id=$1)",
    )
    .bind(s.thread)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(remaining, (0, 0, 0));
    let calls: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_calls c JOIN processing_reservations r ON c.processing_id=r.id
            WHERE r.operator_id=$1 AND r.purpose='assistant' AND c.status='success'
            AND c.input_tokens=69 AND c.output_tokens=12",
    )
    .bind(s.reader)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(calls, 2);
    let (seat, requester, input, delegated): (Uuid, Uuid, Value, bool) = sqlx::query_as(
        "SELECT seat_id,requester_id,input,EXISTS (SELECT FROM task_delegations WHERE task_id=$1)
            FROM tasks WHERE id=$1",
    )
    .bind(task)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((seat, requester), (s.seat, s.reader));
    assert_eq!(input, json!({"request":TITLE,"human_review":false}));
    assert!(!delegated);
    replica.postgres().close().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn maintenance_skips_busy_threads_and_restore_discards_the_backlog(pool: sqlx::PgPool) {
    let s = Scenario::start(pool.clone()).await;
    let expiry: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT expires_at FROM assistant_threads WHERE id=$1")
            .bind(s.thread)
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO assistant_threads (id,owner_id,profile_id,created_at,expires_at)
         SELECT gen_random_uuid(),owner_id,profile_id,statement_timestamp()-interval '31 days',
            statement_timestamp()-n*interval '1 minute'
         FROM assistant_threads CROSS JOIN generate_series(1,130) n WHERE id=$1",
    )
    .bind(s.thread)
    .execute(&pool)
    .await
    .unwrap();
    let mut gate = pool.begin().await.unwrap();
    let locked: Uuid = sqlx::query_scalar(
        "SELECT id FROM assistant_threads ORDER BY expires_at LIMIT 1 FOR UPDATE",
    )
    .fetch_one(&mut *gate)
    .await
    .unwrap();
    let count =
        || sqlx::query_scalar::<_, i64>("SELECT count(*) FROM assistant_threads").fetch_one(&pool);
    tokio::time::timeout(Duration::from_secs(8), s.db.claim_live())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count().await.unwrap(), 67);
    gate.commit().await.unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM assistant_threads WHERE id=$1)")
            .bind(locked)
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    let actor = s.db.authenticate(&s.token).await.unwrap();
    let visible = s.db.assistant_threads(&actor, None).await.unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].id, s.thread);
    assert_eq!(count().await.unwrap(), 3);
    crate::backup::pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    assert_eq!(count().await.unwrap(), 1);
    let retained: (Uuid, chrono::DateTime<chrono::Utc>, i64) =
        sqlx::query_as("SELECT id,expires_at,revision FROM assistant_threads")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(retained, (s.thread, expiry, 1));
    assert!(s.db.authenticate(&s.token).await.is_err());
}

pub(super) async fn release_after_expiry(
    s: &Scenario,
    mut gate: sqlx::Transaction<'_, sqlx::Postgres>,
) {
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *gate)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_stat_activity
                WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))",
        )
        .bind(pid)
        .fetch_one(s.db.postgres())
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    sqlx::query(
        "SELECT pg_sleep(greatest(0,extract(epoch FROM expires_at-clock_timestamp())))
        FROM assistant_threads WHERE id=$1",
    )
    .bind(s.thread)
    .execute(s.db.postgres())
    .await
    .unwrap();
    gate.commit().await.unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn reading_a_conversation_cannot_wait_out_its_expiry(pool: sqlx::PgPool) {
    let s = Scenario::start(pool.clone()).await;
    sqlx::query("UPDATE assistant_threads SET expires_at=clock_timestamp()+interval '2 seconds' WHERE id=$1")
        .bind(s.thread).execute(&pool).await.unwrap();
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM assistant_threads WHERE id=$1 FOR UPDATE")
        .bind(s.thread)
        .execute(&mut *gate)
        .await
        .unwrap();
    let waiting = s.http.get(&s.url).bearer_auth(&s.token).send();
    let (response, ()) = tokio::join!(waiting, release_after_expiry(&s, gate));
    let denied = response.unwrap();
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    assert_eq!(denied.headers()[header::CACHE_CONTROL], "private, no-store");
    assert!(!denied.text().await.unwrap().contains(EVIDENCE));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn an_expired_follow_up_cannot_spend_after_waiting_for_capacity(pool: sqlx::PgPool) {
    let s = Scenario::start(pool.clone()).await;
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("SELECT singleton FROM company_spend WHERE singleton FOR UPDATE")
        .execute(&mut *gate)
        .await
        .unwrap();
    sqlx::query("UPDATE assistant_threads SET expires_at=clock_timestamp()+interval '2 seconds' WHERE id=$1")
        .bind(s.thread).execute(&pool).await.unwrap();
    s.script.resume.notify_one();
    let waiting = s
        .post(
            "messages",
            &json!({"message":FOLLOW_UP,"expected_revision":1,"request_id":Uuid::new_v4()}),
        )
        .send();
    let (response, ()) = tokio::join!(waiting, release_after_expiry(&s, gate));
    let denied = response.unwrap();
    assert_eq!(s.script.calls.load(Ordering::SeqCst), 1);
    let reserved: Vec<i64> = sqlx::query_scalar(
        "SELECT ceiling_micros FROM processing_reservations
            WHERE operator_id=$1 AND purpose='assistant'",
    )
    .bind(s.reader)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(reserved, vec![5]);
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    assert!(!denied.text().await.unwrap().contains(EVIDENCE));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn saving_a_reply_cannot_wait_out_the_original_expiry(pool: sqlx::PgPool) {
    let s = Scenario::start(pool.clone()).await;
    let request = json!({"message":FOLLOW_UP,"request_id":Uuid::new_v4(),"expected_revision":1});
    let pending = tokio::spawn(s.post("messages", &request).send());
    tokio::time::timeout(Duration::from_secs(8), s.script.entered.notified())
        .await
        .unwrap();
    let mut gate = pool.begin().await.unwrap();
    sqlx::query(
        "SELECT 1 FROM assistant_turns WHERE thread_id=$1 AND ciphertext IS NULL FOR UPDATE",
    )
    .bind(s.thread)
    .fetch_one(&mut *gate)
    .await
    .unwrap();
    sqlx::query("UPDATE assistant_threads SET expires_at=clock_timestamp()+interval '2 seconds' WHERE id=$1")
        .bind(s.thread).execute(&pool).await.unwrap();
    s.script.resume.notify_one();
    release_after_expiry(&s, gate).await;
    let denied = pending.await.unwrap().unwrap();
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    assert!(!denied.text().await.unwrap().contains("payroll lead"));
    let retained: (i64, i64) = sqlx::query_as(
        "SELECT revision,(SELECT count(*) FROM assistant_turns WHERE thread_id=$1)
            FROM assistant_threads WHERE id=$1",
    )
    .bind(s.thread)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(retained, (1, 1));
}
