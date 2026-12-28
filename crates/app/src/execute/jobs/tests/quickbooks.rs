use super::*;
use axum::{
    http::{StatusCode, header},
    response::IntoResponse,
};

const BILLING: &str = include_str!("../../../../../../fixtures/roles/billing.json");

#[derive(Default)]
struct Ledger {
    record: Mutex<Value>,
    writes: Mutex<Vec<Value>>,
    reads: Mutex<Vec<bool>>,
    reply: Mutex<Reply>,
    revoke_after_write: Mutex<Option<(Store, Human, Uuid)>>,
    revoke_during_read: Mutex<Option<(Store, Human, Uuid)>>,
}

#[derive(Clone, Copy, Default)]
enum Reply {
    #[default]
    Complete,
    AcceptedRead,
    PartialPreflight,
    LostWrite,
    DeniedWrite,
    ThrottledWrite,
}

async fn fixture(pool: sqlx::PgPool) -> (Run, Arc<Ledger>) {
    let state = Arc::new(Ledger::default());
    *state.record.lock().unwrap() = json!({"Invoice":{"Id":"127","DocNumber":"INV-72","SyncToken":"3",
        "Balance":250.00,"TotalAmt":250.00,"CurrencyRef":{"value":"USD","name":"US Dollar"},
        "BillEmail":{"Address":"private@example.invalid"},"Line":[{"Description":"Sensitive"}]}});
    let app = Router::new()
        .route(
            "/v3/company/987/invoice/127",
            get({
                let state = state.clone();
                move |headers: HeaderMap| async move {
                    authenticated_call(&headers);
                    assert_eq!(headers["accept"], "application/json");
                    let position = {
                        let mut reads = state.reads.lock().unwrap();
                        reads.push(
                            headers
                                .get(header::CACHE_CONTROL)
                                .is_some_and(|v| v == "no-cache"),
                        );
                        reads.len()
                    };
                    let revoke = state.revoke_during_read.lock().unwrap().take();
                    if let Some((db, admin, connection)) = revoke {
                        db.revoke(
                            &admin,
                            openemployee_store::Revocable::Connection,
                            connection,
                        )
                        .await
                        .unwrap();
                    }
                    let body = Json(state.record.lock().unwrap().clone());
                    match (*state.reply.lock().unwrap(), position) {
                        (Reply::AcceptedRead, 1) => (StatusCode::ACCEPTED, body).into_response(),
                        (Reply::PartialPreflight, 2) => {
                            (StatusCode::PARTIAL_CONTENT, body).into_response()
                        }
                        (Reply::LostWrite, n) if n > 2 => {
                            ([(header::CONTENT_RANGE, "bytes 0-100/300")], body).into_response()
                        }
                        _ => body.into_response(),
                    }
                }
            }),
        )
        .route(
            "/v3/company/987/invoice",
            post({
                let state = state.clone();
                move |headers: HeaderMap, Json(body): Json<Value>| async move {
                    authenticated_call(&headers);
                    assert_eq!(headers["accept"], "application/json");
                    state.writes.lock().unwrap().push(body);
                    let output = {
                        let mut record = state.record.lock().unwrap();
                        record["Invoice"]["SyncToken"] = json!("4");
                        record["Invoice"]["PrivateNote"] = json!("OE-REMIT-72");
                        Json(record.clone())
                    };
                    let revoke = state.revoke_after_write.lock().unwrap().take();
                    if let Some((db, admin, connection)) = revoke {
                        db.revoke(
                            &admin,
                            openemployee_store::Revocable::Connection,
                            connection,
                        )
                        .await
                        .unwrap();
                    }
                    match *state.reply.lock().unwrap() {
                        Reply::LostWrite => StatusCode::BAD_GATEWAY.into_response(),
                        Reply::DeniedWrite => StatusCode::FORBIDDEN.into_response(),
                        Reply::ThrottledWrite => StatusCode::TOO_MANY_REQUESTS.into_response(),
                        _ => output.into_response(),
                    }
                }
            }),
        );
    let run = Run::start(
        pool,
        app,
        Preset::Quickbooks,
        "/v3/company/987",
        BILLING,
        "127",
        json!([
            {"capability":"accounting.invoice.read","resource":"127","arguments":{}},
            {"capability":"accounting.invoice.annotate","resource":"127",
                "arguments":{"sync_token":"3","reference":"OE-REMIT-72"}}
        ]),
    )
    .await;
    (run, state)
}

async fn arrange(pool: sqlx::PgPool) -> (Run, Arc<Ledger>) {
    let (run, state) = fixture(pool).await;
    let read = run.verified().await;
    assert_eq!(
        read,
        json!({"Invoice":{"Id":"127","DocNumber":"INV-72","SyncToken":"3",
        "Balance":250.00,"TotalAmt":250.00,"currency":"USD","private_note_available":true}})
    );
    run.approve().await;
    (run, state)
}

write_faults!(
    write_annotate,
    "accounting.invoice.annotate",
    |pool| {
        let (run, _) = arrange(pool).await;
        (run, 2, "/v3/company/987/invoice".into())
    },
    |_| "/v3/company/987/invoice/127".into()
);

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn invoice_annotation_is_sparse_and_versioned(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool).await;
    let receipt = run.verified().await;
    assert_eq!(
        receipt,
        json!({"Invoice":{"Id":"127","SyncToken":"4","PrivateNote":"OE-REMIT-72"}})
    );
    assert_eq!(
        *state.writes.lock().unwrap(),
        vec![json!({"Id":"127","SyncToken":"3","sparse":true,
        "PrivateNote":"OE-REMIT-72"})]
    );
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn quickbooks_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool).await;
    let before = state.record.lock().unwrap().clone();
    assert_eq!(run.verified().await["Invoice"]["SyncToken"], "4");
    run.old_replica_after_write(1, "/v3/company/987/invoice/127", before)
        .await;
    assert_eq!(state.writes.lock().unwrap().len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn invoice_annotation_preserves_existing_private_notes(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool).await;
    state.record.lock().unwrap()["Invoice"]["PrivateNote"] = json!("Finance-owned note");
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(state.writes.lock().unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn an_accepted_read_cannot_prove_invoice_details(pool: sqlx::PgPool) {
    let (run, state) = fixture(pool).await;
    *state.reply.lock().unwrap() = Reply::AcceptedRead;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn invoice_permission_lost_during_read_prevents_a_receipt(pool: sqlx::PgPool) {
    let (run, state) = fixture(pool).await;
    *state.revoke_during_read.lock().unwrap() =
        Some((run.store.clone(), run.admin.clone(), run.connection));
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(state.reads.lock().unwrap().len(), 1);
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn partial_invoice_preflight_cannot_authorize_an_annotation(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool).await;
    *state.reply.lock().unwrap() = Reply::PartialPreflight;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(state.writes.lock().unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn invoice_recovery_requires_complete_current_evidence_without_resubmission(
    pool: sqlx::PgPool,
) {
    let (run, state) = arrange(pool).await;
    *state.reply.lock().unwrap() = Reply::LostWrite;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("ranged invoice accepted after lost reply")
    };
    let db = Store::from_pool(run.store.postgres().clone())
        .await
        .unwrap();
    let runtime = Runtime::new(Duration::from_secs(5)).unwrap();
    assert_eq!(runtime.step(&db, Some(&run.key)).await.unwrap(), Step::Idle);
    let reconcile = || runtime.reconcile(&db, &run.admin, attempt_id, Some(&run.key));
    assert!(!reconcile().await.unwrap());
    *state.reply.lock().unwrap() = Reply::Complete;
    for (field, wrong) in [
        ("SyncToken", "3"),
        ("Id", "128"),
        ("PrivateNote", "OE-OTHER"),
    ] {
        let old = std::mem::replace(
            &mut state.record.lock().unwrap()["Invoice"][field],
            json!(wrong),
        );
        assert!(!reconcile().await.unwrap(), "{field}");
        state.record.lock().unwrap()["Invoice"][field] = old;
    }
    assert!(reconcile().await.unwrap());
    assert!(reconcile().await.is_err());
    assert_eq!(state.writes.lock().unwrap().len(), 1);
    assert_eq!(*state.reads.lock().unwrap(), vec![true; 8]);
    assert_eq!(
        run.receipt(attempt_id).await,
        json!({"Invoice":{"Id":"127","SyncToken":"4","PrivateNote":"OE-REMIT-72"}})
    );
    run.finish().await;
}

async fn refused(pool: sqlx::PgPool, reply: Reply) {
    let (run, state) = arrange(pool).await;
    // The same note may appear independently; a refusal must not be
    // converted to success by observing that coincidental state.
    *state.reply.lock().unwrap() = reply;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(run.step().await, Step::Idle);
    assert_eq!(state.reads.lock().unwrap().len(), 2);
    assert_eq!(state.writes.lock().unwrap().len(), 1);
    assert_eq!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .len(),
        1
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn invoice_rejection_stops_before_an_unrelated_matching_note(pool: sqlx::PgPool) {
    refused(pool, Reply::DeniedWrite).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn invoice_rate_limit_never_triggers_an_automatic_resubmission(pool: sqlx::PgPool) {
    refused(pool, Reply::ThrottledWrite).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn invoice_revocation_after_dispatch_stops_before_readback(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool).await;
    *state.revoke_after_write.lock().unwrap() =
        Some((run.store.clone(), run.admin.clone(), run.connection));
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("verified after revocation")
    };
    assert!(
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
            .await
            .is_err()
    );
    assert_eq!(state.reads.lock().unwrap().len(), 2);
    assert_eq!(state.writes.lock().unwrap().len(), 1);
    let detail = run.store.detail(&run.admin, run.task).await.unwrap();
    assert_eq!(detail.task.state, "needs_reconciliation");
    assert_eq!(detail.receipts.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn quickbooks_interrupted_dispatch_rejects_late_and_partial_readbacks(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    let route = "/v3/company/987/invoice/127";
    let (runtime, db, id) = run.interrupted(2, "/v3/company/987/invoice").await;
    assert_eq!(
        run.recover_once(&runtime, &db, id, 1, route).await,
        json!({"Invoice":{"Id":"127","SyncToken":"4","PrivateNote":"OE-REMIT-72"}})
    );
    assert_eq!(site.writes.lock().unwrap().len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn quickbooks_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = fixture(pool).await.0;
    let evidence = run
        .interrupted_read(1, "/v3/company/987/invoice/127", "accounting.invoice.read")
        .await;
    assert_eq!(evidence["Invoice"]["Id"], "127");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn quickbooks_stale_worker_read(pool: sqlx::PgPool) {
    let run = fixture(pool).await.0;
    run.stale_read(
        1,
        "/v3/company/987/invoice/127",
        "/Invoice/SyncToken",
        json!("2"),
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn quickbooks_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let run = fixture(pool).await.0;
    let evidence = run
        .retry_worker_read(
            1,
            "/v3/company/987/invoice/127",
            "/Invoice/Id",
            json!("128"),
        )
        .await;
    assert_eq!(evidence["Invoice"]["Id"], "127");
}
