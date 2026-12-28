use super::*;
#[path = "study_standby_tests.rs"]
mod standby;
use openemployee_store::{CallOrigin, Correction, FeedbackScope, SeatBudget, Step, UsageQuery};

fn budget(ordinary: i64) -> SeatBudget {
    SeatBudget {
        daily_ceiling: ordinary,
        priority_reserve: 12,
        reserve_priority: 80,
    }
}

async fn restart(pool: sqlx::PgPool) -> Store {
    let options = (*pool.connect_options()).clone();
    pool.close().await;
    Store::from_pool(sqlx::PgPool::connect_with(options).await.unwrap())
        .await
        .unwrap()
}

// The study kept the last regular reservation, even if no request was sent.
// Only an urgent assignment can use the remaining twelve units.
async fn check_priority_reserve(store: &Store, f: &StudyFixture) {
    let task = store
        .submit(
            &f.editor,
            f.seat,
            "Arrange urgent transit",
            json!({"follow_up":"urgent transit"}),
            "urgent",
        )
        .await
        .unwrap();
    let runtime = crate::execute::Runtime::new(Duration::from_secs(20)).unwrap();
    for (priority, expected) in [(79, 0), (80, 12)] {
        store
            .set_priority(&f.editor, task.id, task.revision, priority)
            .await
            .unwrap();
        if priority == 80 {
            store
                .retry_held(&f.editor, task.id, task.revision)
                .await
                .unwrap();
        }
        assert_eq!(
            runtime.step(store, None).await.unwrap(),
            Step::Held { task_id: task.id }
        );
        let totals = store.company_spend(&f.editor).await.unwrap();
        assert_eq!(
            (totals.processing_reservations, totals.task_reservations),
            (12, expected)
        );
    }
    let calls: Vec<(String, Option<i64>)> = sqlx::query_as(
        "SELECT c.status,c.cost_nanos FROM model_calls c
         JOIN model_reservations r ON r.id=c.reservation_id WHERE r.task_id=$1",
    )
    .bind(task.id)
    .fetch_all(store.postgres())
    .await
    .unwrap();
    assert_eq!(calls, [("success".into(), Some(4000))]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_due_reminder_interrupts_study_even_if_another_seat_wins_the_poll(pool: sqlx::PgPool) {
    let gate = Arc::new(StudyGate::default());
    let f = study_fixture(pool.clone(), Some(gate.clone())).await;
    let s = &f.store;
    let original = s.directory(&f.editor).await.unwrap().pop().unwrap();
    let other = s
        .deploy(
            &f.editor,
            openemployee_store::Deploy {
                team_id: f.team,
                role: original.role,
                digest: original.role_digest,
                mode: openemployee_domain::Mode::Supervised,
                name: "Priority work".into(),
                primary: f.model,
                fallback: None,
                bindings: Default::default(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    let due = s
        .submit(&f.editor, f.seat, "Check arrival", json!({}), "reminder")
        .await
        .unwrap();
    let lease = s.claim_live().await.unwrap().unwrap();
    s.wait_until(&lease, chrono::Utc::now() + chrono::Duration::hours(1))
        .await
        .unwrap();
    let runtime = crate::execute::Runtime::new(Duration::from_secs(20)).unwrap();
    let (step, ()) = tokio::join!(Box::pin(runtime.step(s, None)), async {
        tokio::time::timeout(Duration::from_secs(10), gate.started.notified())
            .await
            .unwrap();
        let urgent = s
            .submit(&f.editor, other, "Urgent", json!({}), "rush")
            .await
            .unwrap();
        s.set_priority(&f.editor, urgent.id, urgent.revision, 95)
            .await
            .unwrap();
        sqlx::query("UPDATE tasks SET wake_on=clock_timestamp() WHERE id=$1")
            .bind(due.id)
            .execute(&pool)
            .await
            .unwrap();
        let first = s.claim_live().await.unwrap().unwrap();
        assert_eq!(first.task_id(), urgent.id);
        assert_eq!(
            s.detail(&f.editor, due.id).await.unwrap().task.state,
            "queued"
        );
        s.cancel(&f.editor, due.id, due.revision).await.unwrap();
        gate.reply.notify_one();
    });
    let Step::Study { study_id, .. } = step.unwrap() else {
        panic!("expected a study")
    };
    assert_late_study_withheld(s, &f.editor, f.seat, study_id).await;
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn revised_then_canceled_wait_blocks_study_dispatch_after_restart(pool: sqlx::PgPool) {
    let f = study_fixture(pool.clone(), None).await;
    let s = &f.store;
    s.seat_budget(&f.editor, f.seat, budget(12)).await.unwrap();
    s.company_budget(&f.editor, 24).await.unwrap();
    let task = s
        .submit(&f.editor, f.seat, "Check return date", json!({}), "return")
        .await
        .unwrap();
    let lease = s.claim_live().await.unwrap().unwrap();
    s.wait_until(&lease, chrono::Utc::now() + chrono::Duration::hours(2))
        .await
        .unwrap();
    let reading = s.claim_study().await.unwrap().unwrap();
    let revise = |revision| {
        s.revise(
            &f.editor,
            task.id,
            revision,
            "Check the updated return date",
            json!({}),
        )
    };
    assert!(matches!(
        revise(task.revision + 1).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(
        s.study_status(&f.editor, f.seat).await.unwrap()["history"][0]["state"],
        "reading"
    );
    let updated = revise(task.revision).await.unwrap();
    s.cancel(&f.editor, task.id, updated.revision)
        .await
        .unwrap();

    // The task and study predate this executor. Nothing is still queued.
    let next = restart(pool).await;
    assert!(next.claim_live().await.unwrap().is_none());
    let dispatch = next
        .start_model_call(f.model, CallOrigin::Processing(reading.id))
        .await;
    let calls: i64 = sqlx::query_scalar("SELECT count(*) FROM model_calls WHERE processing_id=$1")
        .bind(reading.id)
        .fetch_one(next.postgres())
        .await
        .unwrap();
    assert_eq!(calls, 0);
    assert!(matches!(dispatch, Err(Error::Conflict(_))));
    let history = next.study_status(&f.editor, f.seat).await.unwrap();
    assert_eq!(history["history"][0]["state"], "interrupted");
    assert_eq!(history["reserved"], 12);
    check_priority_reserve(&next, &f).await;
    next.postgres().close().await;
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reviewer_correction_then_close_withholds_a_charged_study_after_restart(
    pool: sqlx::PgPool,
) {
    let gate = Arc::new(StudyGate::default());
    let f = study_fixture(pool.clone(), Some(gate.clone())).await;
    let s = &f.store;
    s.seat_budget(&f.editor, f.seat, budget(12)).await.unwrap();
    s.company_budget(&f.editor, 24).await.unwrap();
    let member = s.add_employee(&f.editor, "Loan reviewer").await.unwrap().id;
    s.add_membership(&f.editor, member, f.team, "reviewer")
        .await
        .unwrap();
    let reviewer = s
        .authenticate(&s.employee_session(&f.editor, member).await.unwrap())
        .await
        .unwrap();
    let task = s
        .submit(&f.editor, f.seat, "Confirm transit", json!({}), "transit")
        .await
        .unwrap();
    let lease = s.claim_live().await.unwrap().unwrap();
    s.hold(&lease, "awaiting_signature").await.unwrap();
    let runtime = crate::execute::Runtime::new(Duration::from_secs(20)).unwrap();
    let (step, ()) = tokio::join!(runtime.step(s, None), async {
        tokio::time::timeout(Duration::from_secs(30), gate.started.notified())
            .await
            .unwrap();
        let correction = |scope| Correction {
            revision: task.revision,
            scope,
            note: "Use the revised transit date.".into(),
        };
        assert!(matches!(
            s.correct(&reviewer, task.id, correction(FeedbackScope::Personal))
                .await,
            Err(Error::Denied)
        ));
        assert_eq!(
            s.study_status(&f.editor, f.seat).await.unwrap()["history"][0]["state"],
            "reading"
        );
        s.correct(&reviewer, task.id, correction(FeedbackScope::Task))
            .await
            .unwrap();
        s.close_manually(&reviewer, task.id, task.revision + 1, "Already arranged")
            .await
            .unwrap();
        gate.reply.notify_one();
    });
    let Step::Study { study_id, .. } = step.unwrap() else {
        panic!("expected a study")
    };
    let next = restart(pool).await;
    assert_late_study_withheld(&next, &f.editor, f.seat, study_id).await;
    let report = next
        .usage_report(
            &f.editor,
            UsageQuery {
                team: Some(f.team),
                seat: Some(f.seat),
                purpose: Some("study".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(report["recent"].as_array().unwrap().len(), 1);
    assert_eq!(report["recent"][0]["cost_nanos"], "9000");
    assert_eq!(report["recent"][0]["cost_source"], "reported");
    check_priority_reserve(&next, &f).await;
    next.postgres().close().await;
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn study_cannot_resume_after_a_reviewer_reopens_then_closes_an_older_task(
    pool: sqlx::PgPool,
) {
    let gate = Arc::new(StudyGate::default());
    let f = study_fixture(pool, Some(gate.clone())).await;
    let s = &f.store;
    let task = s
        .submit(&f.editor, f.seat, "Lender approval", json!({}), "pickup")
        .await
        .unwrap();
    let lease = s.claim_live().await.unwrap().unwrap();
    s.hold(&lease, "awaiting_approval").await.unwrap();
    let runtime = crate::execute::Runtime::new(Duration::from_secs(20)).unwrap();
    let (step, ()) = tokio::join!(runtime.step(s, None), async {
        tokio::time::timeout(Duration::from_secs(10), gate.started.notified())
            .await
            .unwrap();
        assert!(matches!(
            s.retry_held(&f.editor, task.id, task.revision + 1).await,
            Err(Error::Conflict(_))
        ));
        assert_eq!(
            s.study_status(&f.editor, f.seat).await.unwrap()["history"][0]["state"],
            "reading"
        );
        s.retry_held(&f.editor, task.id, task.revision)
            .await
            .unwrap();
        s.close_manually(&f.editor, task.id, task.revision + 1, "Pickup canceled")
            .await
            .unwrap();
        assert!(s.claim_live().await.unwrap().is_none());
        gate.reply.notify_one();
    });
    let Step::Study { study_id, .. } = step.unwrap() else {
        panic!("no study step")
    };
    assert_late_study_withheld(s, &f.editor, f.seat, study_id).await;
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn disabled_study_interrupts_before_a_late_bill_and_preserves_priority_work(
    pool: sqlx::PgPool,
) {
    let gate = Arc::new(StudyGate::default());
    let StudyFixture {
        store,
        editor,
        seat,
        collection,
        team,
        server,
        ..
    } = study_fixture(pool, Some(gate.clone())).await;
    store.seat_budget(&editor, seat, budget(12)).await.unwrap();
    store.company_budget(&editor, 24).await.unwrap();
    let runtime = crate::execute::Runtime::new(Duration::from_secs(20)).unwrap();
    let (step, ()) = tokio::join!(runtime.step(&store, None), async {
        tokio::time::timeout(Duration::from_secs(10), gate.started.notified())
            .await
            .unwrap();
        let mut off = study_config(collection, 1, 12);
        off.policy.enabled = false;
        store.configure_study(&editor, seat, off).await.unwrap();
        let history = store.study_status(&editor, seat).await.unwrap();
        assert_eq!(history["history"][0]["state"], "interrupted");
        assert_eq!(history["policy"]["enabled"], false);
        let urgent = store
            .submit(&editor, seat, "Late pickup", json!({}), "urgent")
            .await
            .unwrap();
        store
            .set_priority(&editor, urgent.id, urgent.revision, 80)
            .await
            .unwrap();
        let lease = store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), urgent.id);
        store.plan_live(&lease).await.unwrap();
        store.hold(&lease, "awaiting_signature").await.unwrap();
        assert!(store.claim_study().await.unwrap().is_none());
        gate.reply.notify_one();
    });
    let Step::Study { study_id, .. } = step.unwrap() else {
        panic!("no study step")
    };
    assert_late_study_withheld(&store, &editor, seat, study_id).await;
    let report = store
        .usage_report(
            &editor,
            UsageQuery {
                team: Some(team),
                seat: Some(seat),
                purpose: Some("study".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(report["workers"][0]["reserved_today"], 24);
    assert_eq!(report["recent"].as_array().unwrap().len(), 1);
    let call = &report["recent"][0];
    assert_eq!(call["cost_source"], "reported");
    assert_eq!(call["cost_nanos"], "9000");
    assert_eq!(call["input_tokens"], 150);
    assert_eq!(call["output_tokens"], 40);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn pending_study_cannot_draw_from_a_new_priority_reserve(pool: sqlx::PgPool) {
    let f = study_fixture(pool, None).await;
    let study = f.store.claim_study().await.unwrap().unwrap();
    f.store
        .seat_budget(&f.editor, f.seat, budget(0))
        .await
        .unwrap();
    assert!(
        f.store
            .start_model_call(f.model, CallOrigin::Processing(study.id))
            .await
            .is_err()
    );
    f.store.finish_study(study.id, None).await.unwrap();
    let history = f.store.study_status(&f.editor, f.seat).await.unwrap();
    assert_eq!(history["history"][0]["state"], "interrupted");
    assert_eq!(history["reserved"], 12);
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn pending_study_respects_reduced_company_ceiling(pool: sqlx::PgPool) {
    let f = study_fixture(pool, None).await;
    let study = f.store.claim_study().await.unwrap().unwrap();
    f.store.company_budget(&f.editor, 11).await.unwrap();
    assert!(
        f.store
            .start_model_call(f.model, CallOrigin::Processing(study.id))
            .await
            .is_err()
    );
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn study_replacement_releases_the_reader_but_not_its_budget(pool: sqlx::PgPool) {
    let f = study_fixture(pool.clone(), None).await;
    let abandoned = f.store.claim_study().await.unwrap().unwrap();
    let config = |revision| study_config(f.collection, revision, 24);
    assert!(matches!(
        f.store.configure_study(&f.editor, f.seat, config(0)).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(
        f.store.study_status(&f.editor, f.seat).await.unwrap()["history"][0]["state"],
        "reading"
    );
    f.store
        .configure_study(&f.editor, f.seat, config(1))
        .await
        .unwrap();
    let reopened = sqlx::PgPool::connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let store = Store::from_pool(reopened.clone()).await.unwrap();
    let status = store.study_status(&f.editor, f.seat).await.unwrap();
    assert_eq!(status["history"][0]["state"], "interrupted");
    assert_eq!(status["reserved"], 12);
    let fresh = store.claim_study().await.unwrap().unwrap();
    assert_ne!(abandoned.id, fresh.id);
    assert!(matches!(
        store
            .start_model_call(f.model, CallOrigin::Processing(abandoned.id))
            .await,
        Err(Error::Conflict(_))
    ));
    // The old executor returning cannot retire the newer reader. Its full
    // reservation is already included at the exact 24-unit boundary.
    store.finish_study(abandoned.id, None).await.unwrap();
    let next = store
        .start_model_call(f.model, CallOrigin::Processing(fresh.id))
        .await
        .unwrap();
    store
        .finish_model_call(
            next,
            openemployee_store::CallStatus::Unavailable,
            None,
            None,
        )
        .await
        .unwrap();
    store.finish_study(fresh.id, None).await.unwrap();
    let status = store.study_status(&f.editor, f.seat).await.unwrap();
    assert_eq!(status["history"][0]["state"], "unavailable");
    assert_eq!(status["reserved"], 24);
    assert_eq!(status["searches"], 2);
    reopened.close().await;
    f.server.abort();
}
