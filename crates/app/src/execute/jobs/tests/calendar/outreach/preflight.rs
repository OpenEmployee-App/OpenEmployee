use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_missing_original_receipt_during_availability_does_not_move_the_meeting(
    pool: sqlx::PgPool,
) {
    let (mut run, site) = schedule(pool.clone(), args(), StatusCode::OK, false).await;
    let first = original(&run).await;
    request_move(&mut run, move_args(&first)).await;
    run.approve().await;
    site.pause_availability.store(true, Ordering::SeqCst);
    let withdraw = async {
        tokio::time::timeout(std::time::Duration::from_secs(10), site.checking.notified())
            .await
            .unwrap();
        let removed = sqlx::query("UPDATE receipts SET verified=false WHERE attempt_id=$1")
            .bind(Uuid::parse_str(first["attempt"].as_str().unwrap()).unwrap())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(removed.rows_affected(), 1);
        site.answered.notify_one();
    };
    let (step, ()) = tokio::join!(run.step(), withdraw);
    assert_eq!(step, Step::Held { task_id: run.task });
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    assert_eq!(previous_state(&run, &first).await, "communicated");
    assert_eq!(commitment(&run).await, "withdrawn");
    assert_eq!(slots(&run, &first).await, 2);
    assert_calendar_hold(&run, "calendar.authorization_changed").await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn missing_invitation_dependencies_stop_contact_and_release_the_new_reservation(
    pool: sqlx::PgPool,
) {
    let (mut run, site) = schedule(pool.clone(), args(), StatusCode::OK, false).await;
    let seat = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .task
        .seat_id;
    for (cause, change, hold) in [
        (
            "deadline",
            "UPDATE commitments SET due_at=due_at+interval '1 hour'
                      WHERE id=$1",
            "calendar.authorization_changed",
        ),
        (
            "link",
            "DELETE FROM commitment_tasks WHERE commitment_id=$1",
            "calendar.authorization_changed",
        ),
        (
            "guest",
            "DELETE FROM calendar_participant_slots WHERE attempt_id=$1
                  AND participant=sha256(convert_to('newhire@example.org','UTF8'))",
            "calendar.availability_not_confirmed",
        ),
    ] {
        if cause != "deadline" {
            run.task = assign(&run, seat, OWNER, args()).await;
        }
        run.approve().await;
        site.pause_availability.store(true, Ordering::SeqCst);
        let interrupt = async {
            tokio::time::timeout(std::time::Duration::from_secs(10), site.checking.notified())
                .await
                .unwrap();
            let id: Uuid = sqlx::query_scalar(
                "SELECT id FROM commitments WHERE state='planned' AND seat_id=$1",
            )
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(
                sqlx::query(change)
                    .bind(id)
                    .execute(&pool)
                    .await
                    .unwrap()
                    .rows_affected(),
                1
            );
            site.answered.notify_one();
            id
        };
        let (step, id) = tokio::join!(run.step(), interrupt);
        assert_eq!(step, Step::Held { task_id: run.task }, "{cause}");
        assert_calendar_hold(&run, hold).await;
        assert_eq!(site.posts.load(Ordering::SeqCst), 0);
        let refused: bool = sqlx::query_scalar(
            "SELECT c.state='withdrawn' AND a.outcome='rejected'
             AND NOT EXISTS(SELECT FROM receipts WHERE attempt_id=$1)
             AND NOT EXISTS(SELECT FROM calendar_participant_slots WHERE attempt_id=$1)
             FROM commitments c JOIN attempts a ON c.id=a.id WHERE c.id=$1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(refused, "{cause}");
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reinstated_meeting_fences_an_inflight_free_busy_answer(pool: sqlx::PgPool) {
    Box::pin(reinstate(pool)).await;
}

async fn reinstate(pool: sqlx::PgPool) {
    let (mut run, site) = schedule(pool.clone(), args(), StatusCode::OK, false).await;
    let first = original(&run).await;
    let owner = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .task
        .seat_id;
    {
        let mut event = site.event.lock().unwrap();
        let event = event.as_mut().unwrap();
        event["status"] = json!("cancelled");
        event["etag"] = json!("\"g2\"");
    }
    check_status(&mut run, &first).await;
    assert_status(&run, &first, "cancelled").await;
    run.finish().await;
    assert_eq!(slots(&run, &first).await, 0);
    let other = competing_seat(&run, OWNER, GUEST).await;
    let next = assign(&run, other, OWNER, args()).await;
    run.task = next;
    run.approve().await;
    site.pause_availability.store(true, Ordering::SeqCst);
    let lease = run.store.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), next);
    request_observation(
        &mut run,
        owner,
        &first,
        "calendar.event.cancellation_status",
    )
    .await;
    let send = run.runtime.run(&run.store, &lease, Some(&run.key));
    let restore = async {
        tokio::time::timeout(std::time::Duration::from_secs(10), site.checking.notified())
            .await
            .unwrap();
        {
            let mut event = site.event.lock().unwrap();
            let event = event.as_mut().unwrap();
            event["status"] = json!("confirmed");
            event["etag"] = json!("\"g3\"");
        }
        assert_status(&run, &first, "scheduled").await;
        assert_eq!(slots(&run, &first).await, 2);
        site.answered.notify_one();
    };
    let (result, ()) = tokio::join!(send, restore);
    assert_eq!(
        site.posts.load(Ordering::SeqCst),
        1,
        "a stale free/busy answer invited the same guest twice"
    );
    assert_eq!(result.unwrap(), Step::Held { task_id: next });
    run.task = next;
    assert_eq!(commitment(&run).await, "withdrawn");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM calendar_participant_slots")
            .fetch_one(&pool)
            .await
            .unwrap(),
        2
    );
    assert_calendar_hold(&run, "calendar.availability_not_confirmed").await;
}
