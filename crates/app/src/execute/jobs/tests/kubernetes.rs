use super::super::kubernetes::can_link;
use super::*;
use axum::http::StatusCode;
use std::sync::atomic::{AtomicUsize, Ordering};

const SRE: &str = include_str!("../../../../../../fixtures/roles/site-reliability.json");
const UID: &str = "d97fd341-b8f9-4e9d-94f8-fb067ece6a22";
const TARGET: &str = "checkout/api";

fn deployment() -> Value {
    json!({"apiVersion":"apps/v1","kind":"Deployment",
        "metadata":{"name":"api","namespace":"checkout","uid":UID,"resourceVersion":"178","generation":6,
            "annotations":{"kubectl.kubernetes.io/last-applied-configuration":"sensitive"}},
        "spec":{"replicas":3,"template":{"spec":{"containers":[{"env":[{"name":"OTHER","value":"private"}]}]}}},
        "status":{"observedGeneration":6,"readyReplicas":2,"updatedReplicas":3,"availableReplicas":2,
            "conditions":[{"message":"Not exposed"}]}})
}

fn args() -> Value {
    json!({"uid":UID,"version":"178","incident":"INC-29"})
}

struct Cluster {
    record: Mutex<Value>,
    reads: AtomicUsize,
    writes: AtomicUsize,
    pause: Option<PauseReply>,
}

async fn pending_read(
    pool: sqlx::PgPool,
    status: StatusCode,
    interrupt: bool,
) -> (Run, Arc<Cluster>) {
    let state = Arc::new(Cluster {
        record: Mutex::new(deployment()),
        reads: AtomicUsize::new(0),
        writes: AtomicUsize::new(0),
        pause: interrupt.then(PauseReply::default),
    });
    let site = state.clone();
    let app = Router::new().route(
        "/apis/apps/v1/namespaces/checkout/deployments/api",
        get({
            let state = state.clone();
            move |headers: HeaderMap| async move {
                authenticated_call(&headers);
                assert_eq!(headers["cache-control"], "no-cache");
                state.reads.fetch_add(1, Ordering::SeqCst);
                Json(state.record.lock().unwrap().clone())
            }
        })
        .patch(
            move |headers: HeaderMap, Json(body): Json<Value>| async move {
                authenticated_call(&headers);
                assert_eq!(headers["content-type"], "application/merge-patch+json");
                assert_eq!(
                    body,
                    json!({"metadata":{"uid":UID,"resourceVersion":"178",
            "annotations":{"openemployee.app/incident":"INC-29"}}})
                );
                state.writes.fetch_add(1, Ordering::SeqCst);
                let changed = {
                    let mut current = state.record.lock().unwrap();
                    current["metadata"]["resourceVersion"] = json!("180");
                    current["metadata"]["annotations"]["openemployee.app/incident"] =
                        json!("INC-29");
                    Json(current.clone())
                };
                if let Some(pause) = &state.pause {
                    pause.after_change().await;
                }
                if status.is_client_error() {
                    (
                        status,
                        Json(json!({"kind":"Status","code":status.as_u16()})),
                    )
                } else {
                    (status, changed)
                }
            },
        ),
    );
    let run = Run::start(
        pool,
        app,
        Preset::Kubernetes,
        "",
        SRE,
        TARGET,
        json!([
            {"capability":"reliability.deployment.read","resource":TARGET,"arguments":{}},
            {"capability":"reliability.deployment.link","resource":TARGET,"arguments":args()}
        ]),
    )
    .await;
    (run, site)
}

async fn arrange(pool: sqlx::PgPool, status: StatusCode, interrupt: bool) -> (Run, Arc<Cluster>) {
    let (run, site) = pending_read(pool, status, interrupt).await;
    assert_eq!(
        run.verified().await,
        json!({"metadata":{"name":"api","namespace":"checkout",
        "uid":UID,"resourceVersion":"178","generation":6},"desiredReplicas":3,
        "status":{"observedGeneration":6,"readyReplicas":2,"updatedReplicas":3,"availableReplicas":2}})
    );
    run.approve().await;
    (run, site)
}

write_faults!(write_incident, "reliability.deployment.link", |pool| {
    let (run, _) = arrange(pool, StatusCode::OK, false).await;
    (
        run,
        2,
        "/apis/apps/v1/namespaces/checkout/deployments/api".into(),
    )
});

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn links_incident_with_conditional_metadata_patch_only(pool: sqlx::PgPool) {
    let (run, _) = arrange(pool, StatusCode::OK, false).await;
    assert_eq!(
        run.verified().await,
        json!({"metadata":{"name":"api","namespace":"checkout","uid":UID,
        "resourceVersion":"180","annotations":{"openemployee.app/incident":"INC-29"}}})
    );
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn concurrent_annotation_cannot_be_claimed_on_a_conflict(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::CONFLICT, false).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.reads.load(Ordering::SeqCst), 2);
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
}

async fn refused(pool: sqlx::PgPool, status: StatusCode) {
    let (run, site) = arrange(pool, status, false).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(run.step().await, Step::Idle);
    assert_eq!(site.reads.load(Ordering::SeqCst), 2);
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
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
async fn deployment_annotation_denied_by_provider_stays_unverified(pool: sqlx::PgPool) {
    refused(pool, StatusCode::FORBIDDEN).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn deployment_annotation_is_not_repeated_after_rate_limiting(pool: sqlx::PgPool) {
    refused(pool, StatusCode::TOO_MANY_REQUESTS).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn replacement_deployment_does_not_inherit_interrupted_annotation(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK, true).await;
    let (runtime, db, id) = run
        .interrupt_after_change(site.pause.as_ref().unwrap())
        .await;
    let reconcile = || runtime.reconcile(&db, &run.admin, id, Some(&run.key));
    for (key, wrong) in [
        ("uid", json!(Uuid::new_v4())),
        ("resourceVersion", json!("178")),
        ("namespace", json!("other")),
        ("name", json!("other")),
        ("deletionTimestamp", json!(UPDATED)),
        ("annotations", json!({"openemployee.app/incident":"INC-77"})),
    ] {
        let before = std::mem::replace(&mut site.record.lock().unwrap()["metadata"][key], wrong);
        assert!(!reconcile().await.unwrap(), "{key}");
        site.record.lock().unwrap()["metadata"][key] = before;
    }
    assert!(reconcile().await.unwrap());
    assert!(reconcile().await.is_err());
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
    assert_eq!(
        run.receipt(id).await,
        json!({"metadata":{"name":"api","namespace":"checkout","uid":UID,
        "resourceVersion":"180","annotations":{"openemployee.app/incident":"INC-29"}}})
    );
    run.finish().await;
}

#[test]
fn replacement_deletion_and_overwrite_are_not_authorized() {
    let effect = Effect {
        capability: "reliability.deployment.link".into(),
        target: openemployee_domain::Target {
            connection: Uuid::new_v4(),
            resource: TARGET.into(),
        },
        arguments: serde_json::from_value(args()).unwrap(),
    };
    for (key, value) in [
        ("uid", json!(Uuid::new_v4())),
        ("deletionTimestamp", json!(UPDATED)),
        ("resourceVersion", json!("179")),
        ("namespace", json!("other")),
        ("name", json!("frontend")),
        ("annotations", json!({"openemployee.app/incident":"INC-99"})),
    ] {
        let mut different = deployment();
        different["metadata"][key] = value;
        assert!(!can_link(&different, &effect), "{key}");
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn kubernetes_revocation_during_preflight_fences_dispatch(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK, false).await;
    run.revoke_preflight("/apis/apps/v1/namespaces/checkout/deployments/api")
        .await;
    assert_eq!(site.writes.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn kubernetes_lost_reply_waits_for_complete_evidence_once(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK, false).await;
    let route = "/apis/apps/v1/namespaces/checkout/deployments/api";
    let id = run.lost_reply(route).await;
    assert_eq!(
        run.recover_once(&run.runtime, &run.store, id, 1, route)
            .await,
        json!({"metadata":{"name":"api","namespace":"checkout","uid":UID,"resourceVersion":"180","annotations":{"openemployee.app/incident":"INC-29"}}})
    );
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn kubernetes_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, StatusCode::OK, false).await.0;
    let evidence = run
        .interrupted_read(
            1,
            "/apis/apps/v1/namespaces/checkout/deployments/api",
            "reliability.deployment.read",
        )
        .await;
    assert_eq!(evidence["metadata"]["uid"], UID);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn kubernetes_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK, false).await;
    let before = site.record.lock().unwrap().clone();
    assert_eq!(run.verified().await["metadata"]["resourceVersion"], "180");
    // A different resourceVersion is opaque, even if it looks numerically lower.
    site.record.lock().unwrap()["metadata"]["resourceVersion"] = json!("99");
    run.old_replica_after_write(
        1,
        "/apis/apps/v1/namespaces/checkout/deployments/api",
        before,
    )
    .await;
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn kubernetes_stale_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, StatusCode::OK, false).await.0;
    run.stale_read(
        1,
        "/apis/apps/v1/namespaces/checkout/deployments/api",
        "/metadata/generation",
        json!(5),
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn kubernetes_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let run = pending_read(pool, StatusCode::OK, false).await.0;
    let evidence = run
        .retry_worker_read(
            1,
            "/apis/apps/v1/namespaces/checkout/deployments/api",
            "/metadata/name",
            json!("checkout-worker"),
        )
        .await;
    assert_eq!(evidence["metadata"]["uid"], UID);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn kubernetes_withdrawal_during_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, StatusCode::OK, false).await.0;
    run.revoke_read(1, "/apis/apps/v1/namespaces/checkout/deployments/api")
        .await;
}
