use super::*;
use axum::{extract::State, routing::post};
use openemployee_store::{SeatBudget, TaskWait};

#[derive(Default)]
struct Traffic {
    reports: AtomicUsize,
    writes: AtomicUsize,
    reads: AtomicUsize,
}

async fn model(State(counts): State<Arc<Traffic>>, Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(body["reasoning_effort"], "none");
    let data: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    let mut finish = "stop";
    let answer = if let Some(observation) = data.get("verified_observation") {
        assert_eq!(body["max_tokens"], 4096);
        assert_eq!(data.as_object().unwrap().len(), 2);
        assert_eq!(observation["evidence"]["status"], "matched");
        // A provider asking for another dispatch must be rejected.
        match counts.reports.fetch_add(1, Ordering::SeqCst) {
            0 => json!({"kind":"propose","effect":observation["effect"]}),
            1 => json!({"kind":"outcome","report":" \n\t "}),
            2 => json!({"kind":"outcome","report":"a".repeat(8193)}),
            3 => json!({"kind":"outcome","report":"INV-7\0confirmed"}),
            _ => json!({"kind":"outcome","report":"The invoice status is matched."}),
        }
    } else if data["observations"].as_array().unwrap().is_empty() {
        json!({"kind":"propose","effect":{"capability":"billing.reconcile",
          "target":{"connection":data["allowed_tools"][0]["grant"]["connection"],"resource":"INV-7"},
          "arguments":{"status":"matched"}}})
    } else {
        finish = "length";
        json!({"kind":"hold"})
    };
    Json(
        json!({"choices":[{"finish_reason":finish,"message":{"content":answer.to_string()}}],
        "usage":{"prompt_tokens":25,"completion_tokens":50}}),
    )
}

async fn held(
    pool: &sqlx::PgPool,
) -> (
    Ledger,
    Uuid,
    Uuid,
    Arc<Traffic>,
    tokio::task::JoinHandle<()>,
) {
    let traffic = Arc::<Traffic>::default();
    let router = Router::new()
        .route("/model", post(model))
        .route(
            "/invoices/INV-7",
            get(|State(c): State<Arc<Traffic>>| async move {
                c.reads.fetch_add(1, Ordering::SeqCst);
                Json(json!({"id":"INV-7","status":"matched"}))
            })
            .patch(|State(c): State<Arc<Traffic>>| async move {
                c.writes.fetch_add(1, Ordering::SeqCst);
                StatusCode::NO_CONTENT
            }),
        )
        .with_state(traffic.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let ledger = Ledger::with_reply_mode(pool.clone(), &endpoint, true).await;
    let Ledger {
        store, admin, seat, ..
    } = &ledger;
    store.company_budget(admin, 0).await.unwrap();
    store
        .seat_budget(
            admin,
            *seat,
            SeatBudget {
                daily_ceiling: 0,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    let task = store
        .submit(
            admin,
            *seat,
            "Verify invoice",
            json!({"request":"Match the invoice and report its status."}),
            "report",
        )
        .await
        .unwrap()
        .id;
    let runtime = Runtime::new(Duration::from_secs(5)).unwrap();
    assert!(matches!(
        Box::pin(runtime.step(store, None)).await.unwrap(),
        Step::AwaitingApproval { .. }
    ));
    let review = store.detail(admin, task).await.unwrap().review.unwrap();
    store
        .approve(admin, review.id, &review.digest)
        .await
        .unwrap();
    let Step::Verified { attempt_id, .. } = Box::pin(runtime.step(store, None)).await.unwrap()
    else {
        panic!("missing invoice receipt")
    };
    assert!(matches!(
        Box::pin(runtime.step(store, None)).await.unwrap(),
        Step::Held { .. }
    ));
    assert_eq!(
        store.detail(admin, task).await.unwrap().wait,
        Some(TaskWait::TruncatedReply)
    );
    (ledger, task, attempt_id, traffic, server)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn incompatible_direct_replies_hold_without_a_provider_default_retry(pool: sqlx::PgPool) {
    let calls = Arc::new(AtomicUsize::new(0));
    let router = Router::new()
        .route(
            "/model",
            post(
                |State(c): State<Arc<AtomicUsize>>, Json(body): Json<Value>| async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(body["reasoning_effort"], "none");
                    assert_eq!(body["max_tokens"], 1024);
                    StatusCode::BAD_REQUEST
                },
            ),
        )
        .with_state(calls.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let Ledger {
        store, admin, seat, ..
    } = Ledger::with_reply_mode(pool.clone(), &endpoint, true).await;
    store.company_budget(&admin, 0).await.unwrap();
    store
        .seat_budget(
            &admin,
            seat,
            SeatBudget {
                daily_ceiling: 0,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    let task = store
        .submit(
            &admin,
            seat,
            "Check a match",
            json!({"request":"Check the invoice."}),
            "direct",
        )
        .await
        .unwrap();
    let runtime = Runtime::new(Duration::from_secs(5)).unwrap();
    let step = Box::pin(runtime.step(&store, None)).await.unwrap();
    assert_eq!(step, Step::Held { task_id: task.id });
    let detail = store.detail(&admin, task.id).await.unwrap();
    assert_eq!(detail.wait, Some(TaskWait::InvalidReply));
    assert!(detail.review.is_none() && detail.receipts.is_empty());
    assert!(store.claim_live().await.unwrap().is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls WHERE status='rejected'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn replacement_report_never_repeats_the_business_action(pool: sqlx::PgPool) {
    let (ledger, task, receipt, counts, server) = Box::pin(held(&pool)).await;
    let Ledger { store, admin, .. } = &ledger;
    let rev = store.detail(admin, task).await.unwrap().task.revision;
    assert_eq!(
        store
            .detail(admin, task)
            .await
            .unwrap()
            .retry_report_receipt,
        Some(receipt)
    );
    let employee = store.add_employee(admin, "Other employee").await.unwrap();
    let stranger = store
        .authenticate(&store.employee_session(admin, employee.id).await.unwrap())
        .await
        .unwrap();
    assert!(matches!(
        store.retry_report(&stranger, task, rev, receipt).await,
        Err(Error::Denied)
    ));
    assert!(
        store
            .retry_report(admin, task, rev, Uuid::new_v4())
            .await
            .is_err()
    );
    let (a, b) = tokio::join!(
        store.retry_report(admin, task, rev, receipt),
        store.retry_report(admin, task, rev, receipt)
    );
    assert_ne!(a.is_ok(), b.is_ok(), "{a:?} {b:?}");
    let runtime = Runtime::new(Duration::from_secs(5)).unwrap();
    for _ in 0..4 {
        assert!(matches!(
            Box::pin(runtime.step(store, None)).await.unwrap(),
            Step::Held { .. }
        ));
        let refused = store.detail(admin, task).await.unwrap();
        assert_eq!(refused.wait, Some(TaskWait::InvalidReply));
        assert_eq!(refused.retry_report_receipt, Some(receipt));
        assert!(refused.review.is_none() && refused.outcome.is_none());
        store
            .retry_report(admin, task, refused.task.revision, receipt)
            .await
            .unwrap();
    }
    assert!(matches!(
        Box::pin(runtime.step(store, None)).await.unwrap(),
        Step::OutcomeReview { .. }
    ));
    let result = store.detail(admin, task).await.unwrap();
    assert_eq!(result.task.state, "waiting");
    assert!(result.retry_report_receipt.is_none());
    assert_eq!(result.outcome.unwrap().evidence, vec![receipt]);
    assert_eq!(result.receipts.len(), 1);
    assert!(result.shared_result.is_none());
    assert_eq!(counts.writes.load(Ordering::SeqCst), 1);
    assert_eq!(counts.reads.load(Ordering::SeqCst), 1);
    assert_eq!(counts.reports.load(Ordering::SeqCst), 5);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls")
            .fetch_one(&pool)
            .await
            .unwrap(),
        7
    );
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn report_interruption_and_revocation_never_fall_back_to_normal_planning(pool: sqlx::PgPool) {
    let (ledger, task, receipt, counts, server) = Box::pin(held(&pool)).await;
    let Ledger { store, admin, .. } = &ledger;
    let rev = store.detail(admin, task).await.unwrap().task.revision;
    store.retry_report(admin, task, rev, receipt).await.unwrap();
    // The previous release inserted five positional values. It must not
    // acquire a lease that would send this work to the general planner.
    let legacy = sqlx::query(
        "INSERT INTO leases VALUES ($1,$2,$3,1,clock_timestamp()+interval '90 seconds')",
    )
    .bind(ledger.seat)
    .bind(task)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        legacy.as_database_error().unwrap().code().as_deref(),
        Some("23514")
    );
    let lease = store.claim_live().await.unwrap().unwrap();
    let plan = store.plan_live(&lease).await.unwrap();
    assert!(
        store
            .propose(&lease, plan.observations[0].effect.0.clone())
            .await
            .is_err()
    );
    assert!(store.plan_live(&lease).await.is_err());
    assert!(
        store
            .start_model_call(plan.model.id, CallOrigin::Document(plan.reservation))
            .await
            .is_err()
    );
    let _unfinished = store
        .start_model_call(plan.model.id, CallOrigin::Task(plan.reservation))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE leases SET expires_at=clock_timestamp()-interval '1 second' WHERE task_id=$1",
    )
    .bind(task)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(store.sweep_expired().await.unwrap(), 1);
    assert!(store.claim_live().await.unwrap().is_none());
    assert!(
        store
            .propose_outcome(&lease, "Late result", &[receipt])
            .await
            .is_err()
    );
    let detail = store.detail(admin, task).await.unwrap();
    assert_eq!(detail.wait, Some(TaskWait::ReportInterrupted));
    assert_eq!(detail.retry_report_receipt, Some(receipt));
    assert!(matches!(
        store.retry_held(admin, task, detail.task.revision).await,
        Err(Error::Conflict(_))
    ));
    store
        .retry_report(admin, task, detail.task.revision, receipt)
        .await
        .unwrap();
    let retry = store.claim_live().await.unwrap().unwrap();
    let plan = store.plan_live(&retry).await.unwrap();
    store
        .revoke(
            admin,
            openemployee_store::Revocable::Connection,
            ledger.connection,
        )
        .await
        .unwrap();
    assert!(
        store
            .start_model_call(plan.model.id, CallOrigin::Task(plan.reservation))
            .await
            .is_err()
    );
    assert_eq!(counts.reports.load(Ordering::SeqCst), 0);
    assert_eq!(counts.writes.load(Ordering::SeqCst), 1);
    assert_eq!(counts.reads.load(Ordering::SeqCst), 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls WHERE status='pending'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn report_outage_keeps_the_original_scope_and_requires_a_fresh_decision(pool: sqlx::PgPool) {
    let (ledger, task, receipt, counts, server) = Box::pin(held(&pool)).await;
    let Ledger { store, admin, .. } = &ledger;
    let detail = store.detail(admin, task).await.unwrap();
    store
        .retry_report(admin, task, detail.task.revision, receipt)
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.report_receipt(), Some(receipt));
    let plan = store.plan_live(&lease).await.unwrap();
    store.model_unavailable(plan.model.id).await.unwrap();
    store.hold(&lease, "model_reply_timeout").await.unwrap();
    let held = store.detail(admin, task).await.unwrap();
    assert_eq!(
        held.wait,
        Some(TaskWait::ModelUnavailable { timed_out: true })
    );
    assert_eq!(held.retry_report_receipt, Some(receipt));
    assert!(store.claim_live().await.unwrap().is_none());
    assert!(
        store
            .retry_held(admin, task, held.task.revision)
            .await
            .is_err()
    );
    let options = serde_json::to_value(store.model_recovery(admin, task).await.unwrap()).unwrap();
    assert_eq!(options["blocked"], "checkpoint");
    store.company_budget(admin, 1).await.unwrap();
    assert!(
        store
            .detail(admin, task)
            .await
            .unwrap()
            .retry_report_receipt
            .is_none()
    );
    assert!(
        store
            .retry_report(admin, task, held.task.revision, receipt)
            .await
            .is_err()
    );
    assert!(store.claim_live().await.unwrap().is_none());
    assert_eq!(counts.reports.load(Ordering::SeqCst), 0);
    assert_eq!(counts.writes.load(Ordering::SeqCst), 1);
    assert_eq!(counts.reads.load(Ordering::SeqCst), 1);
    server.abort();
}
