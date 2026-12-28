use super::*;
use axum::{Form, http::StatusCode};
use std::collections::BTreeMap;

const BILLING: &str = include_str!("../../../../../../fixtures/roles/billing.json");
const PAYMENT: &str = "pi_23LK4w89";

struct Stripe {
    payment: Mutex<Value>,
    attempts: Mutex<Vec<Uuid>>,
    acknowledge: Mutex<bool>,
}

async fn pending_read(pool: sqlx::PgPool) -> (Run, Arc<Stripe>) {
    let state = Arc::new(Stripe {
        payment: Mutex::new(
            json!({"id":PAYMENT,"object":"payment_intent","status":"succeeded",
            "amount":25000,"amount_received":25000,"currency":"usd","livemode":false,
            "metadata":{"private_field":"Never stored"},"client_secret":"Never exposed",
            "payment_method":"pm_private","receipt_email":"customer@example.invalid"}),
        ),
        attempts: Mutex::new(Vec::new()),
        acknowledge: Mutex::new(false),
    });
    let app = Router::new().route(
        "/v1/payment_intents/pi_23LK4w89",
        get({
            let state = state.clone();
            move |headers: HeaderMap| async move {
                authenticated_call(&headers);
                Json(state.payment.lock().unwrap().clone())
            }
        })
        .post({
            let state = state.clone();
            move |headers: HeaderMap, Form(fields): Form<BTreeMap<String, String>>| async move {
                authenticated_call(&headers);
                assert_eq!(
                    fields,
                    BTreeMap::from([("metadata[openemployee_invoice]".into(), "INV-72".into())])
                );
                let attempt =
                    Uuid::parse_str(headers["idempotency-key"].to_str().unwrap()).unwrap();
                state.attempts.lock().unwrap().push(attempt);
                let mut record = state.payment.lock().unwrap();
                record["metadata"]["openemployee_invoice"] = json!("INV-72");
                if *state.acknowledge.lock().unwrap() {
                    return (StatusCode::OK, Json(record.clone()));
                }
                // Upstream committed but a gateway lost the response. Its stale
                // replica now serves matching data from a different transaction.
                record["id"] = json!("pi_wrong");
                (StatusCode::BAD_GATEWAY, Json(Value::Null))
            }
        }),
    );
    let run = Run::start(
        pool,
        app,
        Preset::Stripe,
        "/v1",
        BILLING,
        PAYMENT,
        json!([
            {"capability":"payment.intent.read","resource":PAYMENT,"arguments":{}},
            {"capability":"payment.intent.link","resource":PAYMENT,"arguments":{
                "invoice":"INV-72","amount_received":25000,"currency":"usd","livemode":false}}
        ]),
    )
    .await;
    (run, state)
}

async fn arrange(pool: sqlx::PgPool) -> (Run, Arc<Stripe>) {
    let (run, state) = pending_read(pool).await;
    assert_eq!(
        run.verified().await,
        json!({"id":PAYMENT,"status":"succeeded","livemode":false,
        "amount":25000,"amount_received":25000,"currency":"usd"})
    );
    run.approve().await;
    (run, state)
}

write_faults!(write_link, "payment.intent.link", |pool| {
    let (run, state) = arrange(pool).await;
    *state.acknowledge.lock().unwrap() = true;
    (run, 2, format!("/v1/payment_intents/{PAYMENT}"))
});

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn payment_link_reconciles_by_id_amount_and_currency_without_repeating_a_write(
    pool: sqlx::PgPool,
) {
    let (run, state) = arrange(pool).await;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("must reconcile")
    };
    assert_eq!(run.step().await, Step::Idle);
    let verify = || {
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
    };
    assert!(!verify().await.unwrap());
    {
        let mut record = state.payment.lock().unwrap();
        record["id"] = json!(PAYMENT);
        record["currency"] = json!("cad");
    }
    assert!(!verify().await.unwrap());
    state.payment.lock().unwrap()["currency"] = json!("usd");
    assert!(verify().await.unwrap());
    assert_eq!(*state.attempts.lock().unwrap(), vec![attempt_id]);
    assert_eq!(
        run.receipt(attempt_id).await,
        json!({"id":PAYMENT,"status":"succeeded",
        "livemode":false,"amount_received":25000,"currency":"usd","metadata":{"openemployee_invoice":"INV-72"}})
    );
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn payment_link_requires_the_exact_received_amount(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool).await;
    state.payment.lock().unwrap()["amount_received"] = json!(24999);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(state.attempts.lock().unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn payment_reconciliation_stops_after_revocation(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool).await;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("must reconcile")
    };
    state.payment.lock().unwrap()["id"] = json!(PAYMENT);
    run.store
        .revoke(
            &run.admin,
            openemployee_store::Revocable::Connection,
            run.connection,
        )
        .await
        .unwrap();
    assert!(
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
            .await
            .is_err()
    );
    assert_eq!(*state.attempts.lock().unwrap(), vec![attempt_id]);
    let detail = run.store.detail(&run.admin, run.task).await.unwrap();
    assert_eq!(detail.task.state, "needs_reconciliation");
    assert_eq!(detail.receipts.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn stripe_denied_write_is_not_credited_or_repeated(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    run.deny_write(&format!("/v1/payment_intents/{PAYMENT}"))
        .await;
    assert!(site.attempts.lock().unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn stripe_interrupted_dispatch_rejects_late_and_partial_readbacks(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    let route = &format!("/v1/payment_intents/{PAYMENT}");
    let (runtime, db, id) = run.interrupted(2, route).await;
    assert!(
        !runtime
            .reconcile(&db, &run.admin, id, Some(&run.key))
            .await
            .unwrap()
    );
    site.payment.lock().unwrap()["id"] = json!(PAYMENT);
    assert_eq!(
        run.recover_once(&runtime, &db, id, 1, route).await,
        json!({"id":PAYMENT,"status":"succeeded","livemode":false,"amount_received":25000,"currency":"usd","metadata":{"openemployee_invoice":"INV-72"}})
    );
    assert_eq!(*site.attempts.lock().unwrap(), vec![id]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn stripe_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool).await.0;
    let evidence = run
        .interrupted_read(1, "/v1/payment_intents/pi_23LK4w89", "payment.intent.read")
        .await;
    assert_eq!(evidence["id"], PAYMENT);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn stripe_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, state) = pending_read(pool).await;
    state.payment.lock().unwrap()["status"] = json!("processing");
    let pending = state.payment.lock().unwrap().clone();
    assert_eq!(run.verified().await["status"], "processing");
    state.payment.lock().unwrap()["status"] = json!("succeeded");
    run.approve().await;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("expected a lost response")
    };
    state.payment.lock().unwrap()["id"] = json!(PAYMENT);
    assert!(
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
            .await
            .unwrap()
    );
    run.old_replica_after_write(1, "/v1/payment_intents/pi_23LK4w89", pending)
        .await;
    assert_eq!(*state.attempts.lock().unwrap(), vec![attempt_id]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn stripe_stale_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool).await.0;
    run.stale_read(
        1,
        "/v1/payment_intents/pi_23LK4w89",
        "/status",
        json!("processing"),
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn stripe_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let run = pending_read(pool).await.0;
    let evidence = run
        .retry_worker_read(
            1,
            "/v1/payment_intents/pi_23LK4w89",
            "/id",
            json!("pi_23LK4w90"),
        )
        .await;
    assert_eq!(evidence["id"], PAYMENT);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn stripe_withdrawal_during_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool).await.0;
    run.revoke_read(1, "/v1/payment_intents/pi_23LK4w89").await;
}
