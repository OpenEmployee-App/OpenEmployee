use super::*;
use axum::http::StatusCode;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) const OPERATIONS: &str =
    include_str!("../../../../../../fixtures/roles/operations.json");
pub(super) const RECORD: &str = "5005/2306b77a-35fb-4b1d-8044-3b14f7f2ca65";

pub(super) fn employment() -> Value {
    json!({"id":"2306b77a-35fb-4b1d-8044-3b14f7f2ca65","person":{"id":"5005"},
        "status":"ONBOARDING","updated_at":ORIGINAL,"employment_start_date":"2026-04-01",
        "cost_centers":[{"id":"hidden"}],"probation_end_date":"2026-07-01"})
}

struct Personnel {
    record: Mutex<Value>,
    writes: AtomicUsize,
    pause: Option<PauseReply>,
    denied: bool,
}

async fn arrange(pool: sqlx::PgPool, interrupt: bool, denied: bool) -> (Run, Arc<Personnel>) {
    onboarding(pool, interrupt, denied, false).await
}

async fn onboarding(
    pool: sqlx::PgPool,
    interrupt: bool,
    denied: bool,
    follow_up: bool,
) -> (Run, Arc<Personnel>) {
    let profile = Arc::new(Personnel {
        record: Mutex::new(json!({"id":"5005","email":"private@example.invalid",
        "status":"ACTIVE","preferred_name":null,"updated_at":ORIGINAL,"gender":"private",
        "custom_attributes":[{"value":"not visible"}]})),
        writes: AtomicUsize::new(0),
        pause: interrupt.then(PauseReply::default),
        denied,
    });
    let site = profile.clone();
    let app = Router::new()
        .route(
            "/v2/persons/5005/employments/2306b77a-35fb-4b1d-8044-3b14f7f2ca65",
            get(|headers: HeaderMap| async move {
                authenticated_call(&headers);
                Json(employment())
            }),
        )
        .route(
            "/v2/persons/5005",
            get({
                let profile = profile.clone();
                move |headers: HeaderMap| async move {
                    authenticated_call(&headers);
                    assert_eq!(headers["cache-control"], "no-cache");
                    Json(profile.record.lock().unwrap().clone())
                }
            })
            .patch(
                move |headers: HeaderMap, Json(payload): Json<Value>| async move {
                    authenticated_call(&headers);
                    assert_eq!(payload, json!({"preferred_name":"Rae"}));
                    profile.writes.fetch_add(1, Ordering::SeqCst);
                    {
                        let mut p = profile.record.lock().unwrap();
                        p["updated_at"] = json!(UPDATED);
                        p["preferred_name"] = json!("Rae");
                    }
                    if let Some(pause) = &profile.pause {
                        pause.after_change().await;
                    }
                    if profile.denied {
                        return StatusCode::FORBIDDEN;
                    }
                    StatusCode::NO_CONTENT
                },
            ),
        );
    let mut steps = vec![
        json!({"capability":"hr.employment.read","resource":RECORD,"arguments":{}}),
        json!({"capability":"hr.profile.read","resource":"5005","arguments":{}}),
        json!({"capability":"hr.profile.preferred_name","resource":"5005",
            "arguments":{"preferred_name":"Rae","updated_at":ORIGINAL}}),
    ];
    if follow_up {
        steps.push(steps[1].clone());
    }
    let run = Run::start(
        pool,
        app,
        Preset::Personio,
        "/v2",
        OPERATIONS,
        RECORD,
        Value::Array(steps),
    )
    .await;
    assert_eq!(
        run.verified().await,
        json!({"id":"2306b77a-35fb-4b1d-8044-3b14f7f2ca65","person":{"id":"5005"},
        "status":"ONBOARDING","updated_at":ORIGINAL,"employment_start_date":"2026-04-01"})
    );
    assert_eq!(
        run.verified().await,
        json!({"id":"5005","status":"ACTIVE","updated_at":ORIGINAL,"preferred_name":null})
    );
    run.approve().await;
    (run, site)
}

write_faults!(write_preferred_name, "hr.profile.preferred_name", |pool| {
    let (run, _) = arrange(pool, false, false).await;
    (run, 2, "/v2/persons/5005".into())
});

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn personio_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, site) = onboarding(pool, false, false, true).await;
    let before = site.record.lock().unwrap().clone();
    let edit = run.verified().await;
    assert_eq!(edit["preferred_name"], "Rae");
    let fresh = std::mem::replace(&mut *site.record.lock().unwrap(), before);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let detail = run.store.detail(&run.admin, run.task).await.unwrap();
    assert_eq!(
        detail.wait,
        Some(openemployee_store::TaskWait::ConflictingRead)
    );
    assert_eq!(detail.receipts.len(), 3);
    assert_eq!(detail.receipts[2].evidence, edit);
    *site.record.lock().unwrap() = fresh;
    run.store
        .retry_held(&run.admin, run.task, detail.task.revision)
        .await
        .unwrap();
    assert_eq!(run.verified().await["preferred_name"], "Rae");
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn interrupted_follow_up_read_preserves_the_confirmed_change(pool: sqlx::PgPool) {
    let (run, site) = onboarding(pool, false, false, true).await;
    let Step::Verified { attempt_id, .. } = run.step().await else {
        panic!("update failed")
    };
    let write = run.receipt(attempt_id).await;
    let read = run
        .interrupted_read(1, "/v2/persons/5005", "hr.profile.read")
        .await;
    assert_eq!(read["preferred_name"], "Rae");
    assert_eq!(run.receipt(attempt_id).await, write);
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn onboarding_distinguishes_employment_from_person_and_limits_profile_change(
    pool: sqlx::PgPool,
) {
    let (run, site) = arrange(pool, false, false).await;
    assert_eq!(
        run.verified().await,
        json!({"id":"5005","status":"ACTIVE","updated_at":UPDATED,"preferred_name":"Rae"})
    );
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn personio_intervening_profile_edit_invalidates_review(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, false, false).await;
    site.record.lock().unwrap()["updated_at"] = json!(UPDATED);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.writes.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn personio_hidden_preferred_name_cannot_authorize_overwrite(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, false, false).await;
    site.record
        .lock()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("preferred_name");
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.writes.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn personio_refusal_cannot_be_overridden_by_matching_profile_data(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, false, true).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(run.step().await, Step::Idle);
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
    assert_eq!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .len(),
        2
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn personio_reconciles_an_interrupted_profile_edit_only_once(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, true, false).await;
    let (runtime, db, id) = run
        .interrupt_after_change(site.pause.as_ref().unwrap())
        .await;
    let reconcile = || runtime.reconcile(&db, &run.admin, id, Some(&run.key));
    for (field, wrong) in [
        ("id", "5006"),
        ("status", "INACTIVE"),
        ("updated_at", ORIGINAL),
        ("preferred_name", "Other"),
    ] {
        let before = std::mem::replace(&mut site.record.lock().unwrap()[field], json!(wrong));
        assert!(!reconcile().await.unwrap(), "{field}");
        site.record.lock().unwrap()[field] = before;
    }
    site.record.lock().unwrap()["error"] = json!("denied");
    assert!(!reconcile().await.unwrap());
    site.record
        .lock()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("error");
    assert!(reconcile().await.unwrap());
    assert!(reconcile().await.is_err());
    assert_eq!(
        run.receipt(id).await,
        json!({"id":"5005","status":"ACTIVE","updated_at":UPDATED,"preferred_name":"Rae"})
    );
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
    run.finish().await;
}

#[test]
fn no_proof_from_another_employment_or_person() {
    let effect = Effect {
        capability: "hr.employment.read".into(),
        target: openemployee_domain::Target {
            connection: Uuid::new_v4(),
            resource: RECORD.into(),
        },
        arguments: Default::default(),
    };
    let mut other = employment();
    other["person"]["id"] = json!("5006");
    assert!(proof(PERSONIO, &effect, other).is_none());
    let mut other = employment();
    other["id"] = json!("2306b77a-35fb-4b1d-8044-3b14f7f2ca66");
    assert!(proof(PERSONIO, &effect, other).is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn personio_revocation_during_preflight_fences_dispatch(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, false, false).await;
    run.revoke_preflight("/v2/persons/5005").await;
    assert_eq!(site.writes.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn personio_lost_reply_waits_for_complete_evidence_once(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, false, false).await;
    let route = "/v2/persons/5005";
    let id = run.lost_reply(route).await;
    assert_eq!(
        run.recover_once(&run.runtime, &run.store, id, 1, route)
            .await,
        json!({"id":"5005","status":"ACTIVE","updated_at":UPDATED,"preferred_name":"Rae"})
    );
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
}
