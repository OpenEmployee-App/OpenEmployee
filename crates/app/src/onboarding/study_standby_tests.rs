use super::*;
use openemployee_store::{
    CollectionGrant, Deploy, ResearchPolicy, ResearchSettings, StandbyRequest,
};

struct Cover {
    study: StudyFixture,
    original: Uuid,
    task: Uuid,
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn the_priority_reserve_cannot_override_a_reduced_company_limit(pool: sqlx::PgPool) {
    let cover = Cover::new(pool, None, 80).await;
    let f = &cover.study;
    let reading = f.store.claim_study().await.unwrap().unwrap();
    f.store.company_budget(&f.editor, 23).await.unwrap();
    cover.expire().await;
    assert!(
        f.store
            .start_model_call(f.model, CallOrigin::Processing(reading.id))
            .await
            .is_err()
    );
    assert_eq!(f.store.sweep_expired().await.unwrap(), 1);
    let task = f.store.detail(&f.editor, cover.task).await.unwrap().task;
    assert_eq!((task.seat_id, task.revision), (cover.original, 1));
    let totals = f.store.company_spend(&f.editor).await.unwrap();
    assert_eq!(
        (totals.task_reservations, totals.processing_reservations),
        (0, 12)
    );
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_late_study_bill_follows_the_standby_but_the_result_cannot_teach(pool: sqlx::PgPool) {
    let gate = Arc::new(StudyGate::default());
    let cover = Cover::new(pool.clone(), Some(gate.clone()), 80).await;
    let f = &cover.study;
    let runtime = crate::execute::Runtime::new(Duration::from_secs(25)).unwrap();
    let (step, ()) = tokio::join!(Box::pin(runtime.step(&f.store, None)), async {
        tokio::time::timeout(Duration::from_secs(20), gate.started.notified())
            .await
            .unwrap();
        Box::pin(cover.recover_and_process(pool.clone())).await;
        gate.reply.notify_one();
    });
    let Step::Study { study_id, seat_id } = step.unwrap() else {
        panic!("expected the late study")
    };
    assert_eq!(seat_id, f.seat);
    let next = restart(pool).await;
    assert_late_study_withheld(&next, &f.editor, f.seat, study_id).await;
    // A retry cannot spend the interrupted study reservation twice.
    assert!(
        next.start_model_call(f.model, CallOrigin::Processing(study_id))
            .await
            .is_err()
    );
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
    let calls = report["recent"].as_array().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["cost_nanos"], "9000");
    assert_eq!(calls[0]["cost_source"], "reported");
    let records: (i64, i64) = sqlx::query_as(
        "SELECT count(*),sum(cost_nanos)::bigint FROM model_calls WHERE status='success'",
    )
    .fetch_one(next.postgres())
    .await
    .unwrap();
    assert_eq!(records, (2, 13000));
    assert!(next.claim_study().await.unwrap().is_none());
    next.postgres().close().await;
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_expired_assignment_outranks_study_before_the_recovery_sweep(pool: sqlx::PgPool) {
    let cover = Cover::new(pool, None, 79).await;
    let f = &cover.study;
    cover.expire().await;
    assert!(f.store.claim_study().await.unwrap().is_none());
    assert_eq!(f.store.sweep_expired().await.unwrap(), 1);
    let picked = f.store.claim_live().await.unwrap().unwrap();
    assert_eq!(picked.task_id(), cover.task);
    assert_eq!(
        f.store
            .detail(&f.editor, cover.task)
            .await
            .unwrap()
            .task
            .seat_id,
        f.seat
    );
    assert!(f.store.plan_live(&picked).await.is_ok());
    assert_eq!(
        f.store.study_status(&f.editor, f.seat).await.unwrap()["reserved"],
        0
    );
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn recovery_cannot_leave_an_ordinary_task_on_an_unfunded_standby(pool: sqlx::PgPool) {
    let cover = Cover::new(pool, None, 79).await;
    let f = &cover.study;
    let reading = f.store.claim_study().await.unwrap().unwrap();
    cover.expire().await;
    assert_eq!(f.store.sweep_expired().await.unwrap(), 1);
    let task = f.store.detail(&f.editor, cover.task).await.unwrap().task;
    assert_eq!((task.seat_id, task.revision), (cover.original, 1));
    let picked = f.store.claim_live().await.unwrap().unwrap();
    assert_eq!(picked.task_id(), cover.task);
    f.store.plan_live(&picked).await.unwrap();
    let state = f.store.study_status(&f.editor, f.seat).await.unwrap();
    assert_eq!(state["history"][0]["id"], json!(reading.id));
    assert_eq!(state["reserved"], 12);
    f.server.abort();
}

impl Cover {
    async fn recover_and_process(&self, pool: sqlx::PgPool) {
        let f = &self.study;
        let s = &f.store;
        let replica = Store::from_pool(pool.clone()).await.unwrap();
        self.expire().await;
        let (a, b) = tokio::join!(s.sweep_expired(), replica.sweep_expired());
        assert_eq!(a.unwrap() + b.unwrap(), 1);
        let task = s.detail(&f.editor, self.task).await.unwrap().task;
        assert_eq!((task.seat_id, task.revision), (f.seat, 2));
        let status = replica.study_status(&f.editor, f.seat).await.unwrap();
        assert_eq!(status["history"][0]["state"], "interrupted");
        assert_eq!(status["reserved"], 12);
        let totals = replica.company_spend(&f.editor).await.unwrap();
        assert_eq!(
            (totals.task_reservations, totals.processing_reservations),
            (0, 12)
        );
        // The scanner is due on each pass. Queue pressure must keep even a
        // blocked search from consuming another study slot.
        sqlx::query("UPDATE seat_study_settings SET next_scan=clock_timestamp()-interval '1 day' WHERE seat_id=$1")
            .bind(f.seat).execute(&pool).await.unwrap();
        for round in 0..12 {
            let key = format!("pile-up-{round}");
            let request = || s.submit(&f.editor, f.seat, "Intake", json!({}), &key);
            let (a, b, reading) = tokio::join!(request(), request(), replica.claim_study());
            let task = a.unwrap();
            assert_eq!(task.id, b.unwrap().id);
            assert!(reading.unwrap().is_none());
            s.cancel(&f.editor, task.id, task.revision).await.unwrap();
        }
        let status = replica.study_status(&f.editor, f.seat).await.unwrap();
        assert_eq!(status["searches"], 1);
        let mut disabled = study_config(f.collection, 1, 12);
        disabled.policy.enabled = false;
        s.configure_study(&f.editor, f.seat, disabled)
            .await
            .unwrap();
        let runtime = crate::execute::Runtime::new(Duration::from_secs(20)).unwrap();
        assert_eq!(
            Box::pin(runtime.step(&replica, None)).await.unwrap(),
            Step::Held { task_id: self.task }
        );
        let detail = json!(s.detail(&f.editor, self.task).await.unwrap());
        assert_eq!(
            detail["research_brief"]["facts"]["requirement"],
            "verify the lender's approval before transit."
        );
        let totals = replica.company_spend(&f.editor).await.unwrap();
        assert_eq!(
            (totals.task_reservations, totals.processing_reservations),
            (12, 12)
        );
    }

    async fn new(pool: sqlx::PgPool, gate: Option<Arc<StudyGate>>, priority: i16) -> Self {
        let f = study_fixture(pool, gate).await;
        let s = &f.store;
        s.company_budget(&f.editor, 24).await.unwrap();
        s.seat_budget(&f.editor, f.seat, budget(12)).await.unwrap();
        let profile = s.directory(&f.editor).await.unwrap().pop().unwrap();
        let original = s
            .deploy(
                &f.editor,
                Deploy {
                    name: "Primary registrar".into(),
                    team_id: f.team,
                    role: profile.role,
                    digest: profile.role_digest.clone(),
                    mode: openemployee_domain::Mode::Supervised,
                    primary: f.model,
                    fallback: None,
                    bindings: Default::default(),
                    company_requests: false,
                },
            )
            .await
            .unwrap();
        s.seat_budget(&f.editor, original, budget(12))
            .await
            .unwrap();
        let worker = serde_json::from_value(
            s.research_settings(&f.editor, original).await.unwrap()["principal_id"].clone(),
        )
        .unwrap();
        s.set_collection_grant(
            &f.editor,
            f.collection,
            2,
            worker,
            Some(CollectionGrant {
                principal_id: worker,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
        for seat in [original, f.seat] {
            s.configure_research(
                &f.editor,
                seat,
                ResearchSettings {
                    role_digest: profile.role_digest.clone(),
                    revision: 0,
                    policy: Some(ResearchPolicy {
                        duty: "check".into(),
                        collections: [f.collection].into(),
                        deep: false,
                        longer_brief_replies: false,
                        brief_reply_tokens: None,
                        direct_brief_replies: false,
                        guided_brief_replies: false,
                        review_packet_findings: false,
                    }),
                },
            )
            .await
            .unwrap();
        }
        let task = s
            .submit(
                &f.editor,
                original,
                "Transit",
                json!({"research_brief":{
                    "question":"What is required before transit?","fields":["requirement"],
                    "field_specs":{"requirement":{"kind":"text","support":"verbatim"}}
                }}),
                "request",
            )
            .await
            .unwrap()
            .id;
        s.set_priority(&f.editor, task, 1, priority).await.unwrap();
        s.set_standby(
            &f.editor,
            task,
            StandbyRequest {
                revision: 1,
                version: None,
                destination: f.seat,
                duration_minutes: 10,
            },
        )
        .await
        .unwrap();
        let active = s.claim_live().await.unwrap().unwrap();
        assert_eq!(active.task_id(), task);
        Self {
            study: f,
            original,
            task,
        }
    }

    async fn expire(&self) {
        assert_eq!(sqlx::query("UPDATE leases SET expires_at=clock_timestamp()-interval '1 second' WHERE task_id=$1")
            .bind(self.task).execute(self.study.store.postgres()).await.unwrap().rows_affected(),1);
    }
}
