use super::*;

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn owner_access_expires_while_a_five_person_rollover_waits(pool: sqlx::PgPool) {
    let f = friday(&pool).await;
    let (saved, _) = f
        .store
        .create_round_schedule(&f.owner, f.seed, f.plan.clone(), "dispatch")
        .await
        .unwrap();
    let schedule: Uuid = serde_json::from_value(saved["id"].clone()).unwrap();
    f.store
        .close_manually(&f.owner, f.seed, 1, "Authorized the schedule")
        .await
        .unwrap();
    start_friday(&pool).await;
    let first = f.store.advance_round_schedule(true).await.unwrap().unwrap();
    let (last, worker): (Uuid, Uuid) = sqlx::query_as(
        "SELECT task_id,principal_id FROM team_round_assignments WHERE round_id=$1 AND seat_id=$2",
    )
    .bind(first)
    .bind(f.plan.reports[4].seat_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut pending = BTreeSet::new();
    for _ in 0..6 {
        let Step::AwaitingApproval { task_id } = f.store.fixture_step().await.unwrap() else {
            panic!("expected review")
        };
        assert!(pending.insert(task_id));
    }
    assert!(pending.remove(&last));
    for task in pending {
        verify(&f.store, &f.owner, task).await;
    }
    // Four verified results before the cutoff. The fifth result is late.
    sqlx::query(
        "UPDATE commitments SET due_at=(SELECT max(completed_at) FROM team_round_assignments)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE team_rounds SET check_at=(SELECT due_at-interval '1 minute' FROM commitments)",
    )
    .execute(&pool)
    .await
    .unwrap();
    verify(&f.store, &f.owner, last).await;
    let source = pin_round_source(&f.store, &f.admin, &f.owner, last, worker).await;
    let promise = f.store.commitments(&f.owner).await.unwrap().remove(0);
    let first_status = f.store.team_round(&f.owner, first).await.unwrap();
    assert_eq!(first_status["verified"], 5);
    assert_eq!(first_status["missed"], true);
    assert_eq!(first_status["attention"], false);

    sqlx::query(
        "UPDATE team_round_occurrences SET start_at=start_at-interval '1 day',
        check_at=check_at-interval '1 day',due_at=due_at-interval '1 day'
        WHERE schedule_id=$1 AND state='planned'",
    )
    .bind(schedule)
    .execute(&pool)
    .await
    .unwrap();
    let (team, period): (Uuid, String) = sqlx::query_as(
        "SELECT team_id,period FROM team_round_occurrences
        WHERE schedule_id=$1 AND state='planned' ORDER BY start_at LIMIT 1",
    )
    .bind(schedule)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut gate = pool.begin().await.unwrap();
    let key = json!([team, f.plan.project, f.plan.duty, period, f.plan.work_item]);
    let pid: i32 = sqlx::query_scalar(
        "SELECT pg_backend_pid() FROM pg_advisory_xact_lock(hashtextextended($1,0))",
    )
    .bind(format!("team-round:{key}"))
    .fetch_one(&mut *gate)
    .await
    .unwrap();
    let expire = async {
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_stat_activity
                WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))",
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
        // Simulate expiry for the escalation owner alone, preserving the
        // worker's current proof and the independent reviewer's access.
        sqlx::query(
            "UPDATE knowledge_members SET expires_at=clock_timestamp()-interval '1 second'
            WHERE collection_id=$1 AND principal_id=$2",
        )
        .bind(source)
        .bind(f.owner.id())
        .execute(&mut *gate)
        .await
        .unwrap();
        gate.commit().await.unwrap();
    };
    let (issued, ()) = tokio::join!(f.store.advance_round_schedule(true), expire);
    assert!(
        issued.unwrap().is_none(),
        "issued another five assignments after the owner lost the supporting proof"
    );
    assert!(matches!(
        f.store.team_round(&f.owner, first).await,
        Err(Error::NotFound)
    ));
    assert_eq!(
        f.store.team_round(&f.admin, first).await.unwrap()["verified"],
        5
    );
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    assert_eq!(restarted.advance_round_schedule(true).await.unwrap(), None);
    let held = restarted.round_schedule(&f.owner, schedule).await.unwrap();
    assert_eq!(held["schedule"]["state"], "held");
    assert_eq!(held["schedule"]["issued"], 1);
    let revision = held["schedule"]["revision"].as_i64().unwrap();
    assert!(
        restarted
            .change_round_schedule(&f.owner, schedule, revision, Command::Resume)
            .await
            .is_err()
    );
    let unchanged = restarted.commitments(&f.owner).await.unwrap();
    assert_eq!(unchanged.len(), 1);
    assert_eq!(
        (unchanged[0].id, unchanged[0].revision, unchanged[0].due_at),
        (promise.id, promise.revision, promise.due_at)
    );
    assert_eq!(unchanged[0].state, "planned");
    assert!(
        restarted
            .decisions(&f.owner, Default::default())
            .await
            .unwrap()
            .round_checks
            .is_empty()
    );
    sqlx::query(
        "UPDATE knowledge_members SET expires_at=NULL WHERE collection_id=$1 AND principal_id=$2",
    )
    .bind(source)
    .bind(f.owner.id())
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(restarted.advance_round_schedule(true).await.unwrap(), None);
    restarted
        .change_round_schedule(&f.owner, schedule, revision, Command::Resume)
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        restarted.advance_round_schedule(true),
        f.store.advance_round_schedule(true)
    );
    let issued: Vec<_> = [a.unwrap(), b.unwrap()].into_iter().flatten().collect();
    assert_eq!(issued.len(), 1);
    let second = restarted.team_round(&f.owner, issued[0]).await.unwrap();
    assert_eq!(second["expected"], 5);
    assert_eq!(second["verified"], 0);
    assert_eq!(second["period"], period);
    assert_eq!(
        restarted.team_round(&f.owner, first).await.unwrap()["missed"],
        true
    );
    let counts: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT
        (SELECT count(*) FROM team_round_assignments),(SELECT count(*) FROM commitments),
        (SELECT count(*) FROM chat_cards),(SELECT count(*) FROM receipts WHERE verified)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (10, 2, 0, 6));
}
