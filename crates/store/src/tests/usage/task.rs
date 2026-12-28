use super::*;
use crate::{CallOrigin, CallStatus, ModelRates, TokenUsage};

#[sqlx::test(migrations = false)]
#[ignore = "requires a disposable Postgres test cluster"]
async fn upgrade_does_not_give_old_reservations_the_current_lease(pool: PgPool) {
    use sqlx::migrate::Migrator;

    Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version < 155)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    }
    .run(&pool)
    .await
    .unwrap();
    let store = Store { pool: pool.clone() };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let task = crate::tests::prior_task(&pool, &admin, seat, "Outstanding request").await;
    let model = Uuid::new_v4();
    let unused = Uuid::new_v4();
    let sent = Uuid::new_v4();
    sqlx::query("INSERT INTO model_profiles(id,profile) VALUES($1,$2)")
        .bind(model)
        .bind(
            json!({"model":"fixture","label":"Test","endpoint":"http://127.0.0.1:1",
            "data":{"scope":"all_authorized"},"max_call_micros":17}),
        )
        .execute(&pool)
        .await
        .unwrap();
    // Seed the pre-155 lease directly. The current queue checks requirements
    // that did not exist when these two reservations were issued.
    sqlx::query(
        "WITH current_seat AS (
            UPDATE seats SET mode='supervised',primary_model=$1,generation=generation+1
            WHERE id=$2 RETURNING id,generation
         ) INSERT INTO leases(seat_id,task_id,token,generation,expires_at)
           SELECT id,$3,gen_random_uuid(),generation,clock_timestamp()+interval '1 hour'
           FROM current_seat",
    )
    .bind(model)
    .bind(seat)
    .bind(task.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE tasks SET pinned_model=$1,state='running' WHERE id=$2")
        .bind(model)
        .bind(task.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO model_reservations(id,task_id,seat_id,profile_id,day,ceiling_micros)
        SELECT r,$1,$2,$3,(now() AT TIME ZONE 'UTC')::date,17 FROM unnest($4::uuid[]) AS r",
    )
    .bind(task.id)
    .bind(seat)
    .bind(model)
    .bind([unused, sent])
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO model_calls(id,profile_id,reservation_id,purpose,day,status,finished_at,cost_nanos,cost_source)
        SELECT gen_random_uuid(),profile_id,id,'task',day,'success',now(),9000,'reported'
        FROM model_reservations WHERE id=$1")
        .bind(sent).execute(&pool).await.unwrap();
    let before = json!(store.task_usage(&admin, task.id).await.unwrap());
    assert_eq!(before["totals"]["reserved_micros"], 34);
    assert_eq!(before["totals"]["reported_nanos"], "9000");
    assert_eq!(before["totals"]["unused"], 1);
    let upgraded = Store::from_pool(pool.clone()).await.unwrap();
    sqlx::query(
        "SELECT 1 FROM leases l JOIN seats s ON s.id=l.seat_id AND s.generation=l.generation
         JOIN tasks t ON t.id=l.task_id AND t.seat_id=s.id
         WHERE t.id=$1 AND t.state='running' AND l.expires_at>clock_timestamp()",
    )
    .bind(task.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    for reservation in [unused, sent] {
        assert!(matches!(
            upgraded
                .start_model_call(model, CallOrigin::Task(reservation))
                .await,
            Err(Error::Denied)
        ));
    }
    assert_eq!(
        before,
        json!(upgraded.task_usage(&admin, task.id).await.unwrap())
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn task_usage_preserves_prior_attempts_and_historical_prices_after_transfer(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let standby = store.fixture_standby(&admin, seat).await.unwrap();
    let task = store
        .submit(&admin, seat, "Private request", payload(), "transfer")
        .await
        .unwrap();
    let profile: Uuid = sqlx::query_scalar(
        "INSERT INTO model_profiles(id,profile) VALUES(gen_random_uuid(),
            '{\"label\":\"Private provider\",\"model\":\"private\",\"max_call_micros\":500,
              \"endpoint\":\"http://127.0.0.1:1\",\"data\":{\"scope\":\"all_authorized\"}}') RETURNING id",
    ).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE seats SET mode='supervised',primary_model=$1 WHERE id IN ($2,$3)")
        .bind(profile)
        .bind(seat)
        .bind(standby)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE tasks SET pinned_model=$1 WHERE id=$2")
        .bind(profile)
        .bind(task.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        store.claim_live().await.unwrap().unwrap().task_id(),
        task.id
    );
    let reserve = async |worker: Uuid| -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO model_reservations(id,task_id,seat_id,profile_id,day,ceiling_micros,
                lease_generation,task_revision,policy_revision)
             SELECT gen_random_uuid(),t.id,s.id,$3,(now() AT TIME ZONE 'UTC')::date,17,
                s.generation,t.revision,s.policy_revision
             FROM tasks t,seats s WHERE t.id=$1 AND s.id=$2 RETURNING id",
        )
        .bind(task.id)
        .bind(worker)
        .bind(profile)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let rates = ModelRates {
        input_nanos: 100,
        cached_input_nanos: 10,
        output_nanos: 600,
    };
    let original = store
        .model_rates(&admin, profile, Some((0, Some(rates))))
        .await
        .unwrap();
    let first = store
        .start_model_call(profile, CallOrigin::Document(reserve(seat).await))
        .await
        .unwrap();
    let report = store
        .usage_report(&admin, UsageQuery::default())
        .await
        .unwrap();
    let request = || UsageQuery {
        request: Some(serde_json::from_value(report["recent"][0]["id"].clone()).unwrap()),
        ..Default::default()
    };
    let pending = store.usage_report(&admin, request()).await.unwrap();
    assert_eq!(pending["request"]["status"], "pending");
    assert!(pending.get("dispatch_rates").is_none());
    store
        .model_rates(&admin, profile, Some((original.id, None)))
        .await
        .unwrap();
    store
        .transfer(&admin, task.id, standby, task.revision)
        .await
        .unwrap();
    let counts = TokenUsage {
        input: 125,
        output: 20,
        cached: Some(100),
        reasoning: Some(9),
    };
    store
        .finish_model_call(first, CallStatus::Invalid, Some(counts), None)
        .await
        .unwrap();
    let settled = store.usage_report(&admin, request()).await.unwrap();
    assert_eq!(settled["request"]["cost_nanos"], "15500");
    assert!(settled["request"]["seat_id"].is_null());
    assert!(settled["request"]["task_id"].is_null());
    assert_eq!(
        settled["dispatch_rates"],
        json!({"revision":original.id.to_string(),"rates":rates})
    );
    assert_eq!(
        store.claim_live().await.unwrap().unwrap().task_id(),
        task.id
    );
    let retry = store
        .start_model_call(profile, CallOrigin::Document(reserve(standby).await))
        .await
        .unwrap();
    store
        .finish_model_call(
            retry,
            CallStatus::Success,
            Some(TokenUsage {
                input: 12,
                output: 4,
                cached: None,
                reasoning: None,
            }),
            Some(24000),
        )
        .await
        .unwrap();
    let unknown = store
        .start_model_call(profile, CallOrigin::Task(reserve(standby).await))
        .await
        .unwrap();
    store
        .finish_model_call(unknown, CallStatus::Unavailable, None, None)
        .await
        .unwrap();
    let _pending = store
        .start_model_call(profile, CallOrigin::Task(reserve(standby).await))
        .await
        .unwrap();
    reserve(standby).await;
    // Even imported reservations on this task may not expose another team's costs.
    let unrelated = reserve(fixture.seats[1]).await;
    assert!(matches!(
        store
            .start_model_call(profile, CallOrigin::Document(unrelated))
            .await,
        Err(Error::Denied)
    ));
    sqlx::query("INSERT INTO model_calls(id,profile_id,reservation_id,purpose,day,status,finished_at,cost_nanos,cost_source)
        SELECT gen_random_uuid(),profile_id,id,'document',day,'success',now(),77777,'reported'
        FROM model_reservations WHERE id=$1")
        .bind(unrelated).execute(&pool).await.unwrap();
    let value = json!(store.task_usage(&admin, task.id).await.unwrap());
    assert_eq!(value["seat_id"], json!(standby));
    assert_eq!(value["revision"], task.revision + 1);
    let totals = &value["totals"];
    assert_eq!(totals["reservations"], 5);
    assert_eq!(totals["reserved_micros"], 85);
    assert_eq!(totals["calls"], 4);
    assert_eq!(totals["pending"], 1);
    assert_eq!(totals["unused"], 1);
    assert_eq!(totals["failed"], 2);
    assert_eq!(totals["estimated_nanos"], "15500");
    assert_eq!(totals["reported_nanos"], "24000");
    assert_eq!(totals["over_ceiling"], 1);
    assert_eq!(totals["unpriced"], 1);
    assert_eq!(totals["metered"], 2);
    assert_eq!(totals["cached_metered"], 1);
    assert_eq!(totals["reasoning_metered"], 1);
    assert_eq!(totals["input_tokens"], 137);
    assert_eq!(totals["output_tokens"], 24);
    assert_eq!(totals["cached_tokens"], 100);
    assert_eq!(totals["reasoning_tokens"], 9);
    let attempts = value["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 5);
    assert_eq!(attempts[0]["cost_nanos"], "15500");
    assert_eq!(attempts[1]["cost_source"], "reported");
    assert_eq!(attempts[2]["status"], "unavailable");
    assert_eq!(attempts[3]["status"], "pending");
    assert_eq!(attempts[4]["status"], "reserved");
    assert!(!value.to_string().contains("Private"));

    // The successful follow-up has a real charge, but neither that charge
    // nor the pending call belongs in the cost of failed work.
    let report = store
        .usage_report(
            &admin,
            UsageQuery {
                failed: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        report["failure_costs"],
        json!({
            "calls":2,"reported_calls":0,"reported_nanos":null,
            "estimated_calls":1,"estimated_nanos":"15500","free_calls":0,"unpriced":1
        })
    );
    assert_eq!(total(&report)["cached_tokens"], 100);
    assert_eq!(total(&report)["pending"], 0);
    assert_eq!(
        report["coverage"],
        json!({"reserved_micros":"34","pending_reserved_micros":"0","unpriced_reserved_micros":"17",
            "finished_unpriced":1,"finished_unmetered":1})
    );
    // One reservation never became a request. The unrelated successful
    // call has a reported cost but no tokens and must not count as unpriced.
    let all = store
        .usage_report(&admin, UsageQuery::default())
        .await
        .unwrap();
    assert_eq!(all["budget"]["task_reservations"], 102);
    assert_eq!(
        all["coverage"],
        json!({"reserved_micros":"85","pending_reserved_micros":"17","unpriced_reserved_micros":"17",
            "finished_unpriced":1,"finished_unmetered":2})
    );
    for (kind, count) in [("pending", 1), ("price", 1), ("tokens", 2)] {
        let gap = store
            .usage_report(
                &admin,
                UsageQuery {
                    missing: Some(kind.into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(total(&gap)["calls"], count);
        assert_eq!(gap["coverage"]["reserved_micros"], (17 * count).to_string());
        assert_eq!(gap["recent"].as_array().unwrap().len(), count);
        assert_eq!(total(&gap)["pending"], usize::from(kind == "pending"));
        assert_eq!(total(&gap)["reported_calls"], usize::from(kind == "tokens"));
    }
    assert!(matches!(
        store
            .usage_report(
                &admin,
                UsageQuery {
                    missing: Some("all".into()),
                    ..Default::default()
                }
            )
            .await,
        Err(Error::Invalid(_))
    ));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn task_usage_rechecks_a_time_limited_role_after_waiting(pool: PgPool) {
    use crate::local_access::{Permission, RoleUpdate};
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let user = store.add_employee(&admin, "Reviewer").await.unwrap().id;
    store
        .add_membership(&admin, user, team, "reviewer")
        .await
        .unwrap();
    let reader = store
        .authenticate(&store.employee_session(&admin, user).await.unwrap())
        .await
        .unwrap();
    let task = store
        .submit(&admin, seat, "Reconcile", payload(), "stale-permission")
        .await
        .unwrap();
    let grant = Uuid::new_v4();
    store
        .set_local_role(
            &admin,
            grant,
            RoleUpdate {
                expected_revision: 0,
                enabled: true,
                label: "Usage reviewer".into(),
                people: [user].into(),
                groups: Default::default(),
                permissions: [Permission::ViewUsage].into(),
                expires_at: Some(chrono::Utc::now() + chrono::TimeDelta::hours(1)),
            },
        )
        .await
        .unwrap();
    assert!(store.task_usage(&reader, task.id).await.is_ok());
    let failed = || UsageQuery {
        failed: true,
        ..Default::default()
    };
    assert!(store.usage_report(&reader, failed()).await.is_ok());
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE model_calls IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid() FROM tasks WHERE id=$1 FOR UPDATE")
        .bind(task.id)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    let expire = async {
        tokio::time::timeout(std::time::Duration::from_secs(8), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT count(*) >= 2 FROM pg_stat_activity
                WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid))",
            )
            .bind(pid)
            .fetch_one(&pool)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        // Simulate passing the expiry time after the initial permission check.
        sqlx::query(
            "UPDATE local_roles SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1",
        )
        .bind(grant)
        .execute(&mut *blocker)
        .await
        .unwrap();
        blocker.commit().await.unwrap();
    };
    let (read, company, ()) = tokio::join!(
        store.task_usage(&reader, task.id),
        store.usage_report(&reader, failed()),
        expire
    );
    assert!(matches!(read, Err(Error::NotFound)));
    assert!(matches!(company, Err(Error::Denied)));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn task_usage_rejects_partial_and_inconsistent_ledgers(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let task = store
        .submit(&admin, seat, "Reconcile", payload(), "oversize")
        .await
        .unwrap();
    let profile: Uuid = sqlx::query_scalar(
        "INSERT INTO model_profiles(id,profile) VALUES(gen_random_uuid(),
            '{\"label\":\"Local\",\"model\":\"private\",\"max_call_micros\":0}') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let insert = async |count: i64| {
        sqlx::query(
            "INSERT INTO model_reservations(id,task_id,seat_id,profile_id,day,ceiling_micros)
            SELECT gen_random_uuid(),$1,$2,$3,current_date,0 FROM generate_series(1,$4)",
        )
        .bind(task.id)
        .bind(seat)
        .bind(profile)
        .bind(count)
        .execute(&pool)
        .await
        .unwrap();
    };
    insert(24).await;
    sqlx::query("INSERT INTO model_calls(id,profile_id,reservation_id,purpose,day,status,finished_at,cost_nanos,cost_source)
        SELECT gen_random_uuid(),profile_id,id,'task',day,'success',now(),
            CASE WHEN row_number() OVER (ORDER BY id)=1 THEN 0 ELSE 1000000000000001 END,
            CASE WHEN row_number() OVER (ORDER BY id)=1 THEN 'free' ELSE 'estimate' END
        FROM model_reservations WHERE task_id=$1").bind(task.id).execute(&pool).await.unwrap();
    let value = json!(store.task_usage(&admin, task.id).await.unwrap());
    assert_eq!(value["totals"]["reservations"], 24);
    assert_eq!(value["totals"]["free"], 1);
    assert_eq!(value["totals"]["estimated_nanos"], "23000000000000023");
    assert_eq!(value["totals"]["input_tokens"], Value::Null);
    sqlx::query("UPDATE model_calls SET cost_nanos=1 WHERE cost_source='free'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        store.task_usage(&admin, task.id).await,
        Err(Error::Conflict(_))
    ));
    sqlx::query("UPDATE model_calls SET cost_nanos=0 WHERE cost_source='free'")
        .execute(&pool)
        .await
        .unwrap();
    insert(1).await;
    assert!(matches!(
        store.task_usage(&admin, task.id).await,
        Err(Error::Conflict(_))
    ));
}
