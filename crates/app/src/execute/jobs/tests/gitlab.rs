use super::super::gitlab::can_assign;
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

const DEVELOPER: &str = include_str!("../../../../../../fixtures/roles/software-developer.json");

fn issue() -> Value {
    json!({"iid":9,"project_id":42,"id":3358,"state":"opened","issue_type":"issue",
        "title":"Validate billing import","description":"Private contents","assignees":[],
        "author":{"name":"Private"},"confidential":false,"updated_at":ORIGINAL})
}

struct Site {
    record: Mutex<Value>,
    writes: AtomicUsize,
    pause: Option<PauseReply>,
}

async fn pending_read(pool: sqlx::PgPool, interrupt: bool) -> (Run, Arc<Site>) {
    let item = Arc::new(Site {
        record: Mutex::new(issue()),
        writes: AtomicUsize::new(0),
        pause: interrupt.then(PauseReply::default),
    });
    let site = item.clone();
    let app = Router::new().route(
        "/api/v4/projects/42/issues/9",
        get({
            let item = item.clone();
            move |headers: HeaderMap| async move {
                authenticated_call(&headers);
                assert_eq!(headers["cache-control"], "no-cache");
                Json(item.record.lock().unwrap().clone())
            }
        })
        .put(
            move |headers: HeaderMap, Json(body): Json<Value>| async move {
                authenticated_call(&headers);
                assert_eq!(body, json!({"assignee_ids":[912]}));
                item.writes.fetch_add(1, Ordering::SeqCst);
                let updated = {
                    let mut record = item.record.lock().unwrap();
                    record["assignees"] = json!([{"id":912,"username":"private"}]);
                    record["updated_at"] = json!(UPDATED);
                    Json(record.clone())
                };
                if let Some(pause) = &item.pause {
                    pause.after_change().await;
                }
                updated
            },
        ),
    );
    let run=Run::start(pool,app,Preset::Gitlab,"/api/v4",DEVELOPER,"42/9",json!([
        {"capability":"development.issue.read","resource":"42/9","arguments":{}},
        {"capability":"development.issue.assign","resource":"42/9","arguments":{"assignee":912,"issue_id":3358,"updated_at":ORIGINAL}}
    ])).await;
    (run, site)
}

async fn arrange(pool: sqlx::PgPool, interrupt: bool) -> (Run, Arc<Site>) {
    let (run, site) = pending_read(pool, interrupt).await;
    assert_eq!(
        run.verified().await,
        json!({"iid":9,"project_id":42,"id":3358,"state":"opened",
        "title":"Validate billing import","assignees":[],"confidential":false,"updated_at":ORIGINAL})
    );
    run.approve().await;
    (run, site)
}

write_faults!(write_assign, "development.issue.assign", |pool| {
    let (run, _) = arrange(pool, false).await;
    (run, 2, "/api/v4/projects/42/issues/9".into())
});

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn gitlab_handoff_is_bound_to_project_issue_and_person(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, false).await;
    assert_eq!(
        run.verified().await,
        json!({"iid":9,"project_id":42,"id":3358,
        "assignees":[{"id":912}],"updated_at":UPDATED})
    );
    run.finish().await;
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn gitlab_rejects_an_issue_replaced_after_review(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, false).await;
    site.record.lock().unwrap()["id"] = json!(3359);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.writes.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn gitlab_reconciles_an_interrupted_handoff_only_for_the_original_issue(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, true).await;
    let (runtime, db, id) = run
        .interrupt_after_change(site.pause.as_ref().unwrap())
        .await;
    let reconcile = || runtime.reconcile(&db, &run.admin, id, Some(&run.key));
    for (field, wrong) in [
        ("id", json!(3359)),
        ("project_id", json!(43)),
        ("iid", json!(10)),
        ("updated_at", json!(ORIGINAL)),
        ("assignees", json!([{"id":912},{"id":913}])),
        ("assignees", json!([{"id":999}])),
        ("confidential", json!(true)),
        ("moved_to_id", json!(3360)),
    ] {
        let before = std::mem::replace(&mut site.record.lock().unwrap()[field], wrong);
        assert!(!reconcile().await.unwrap(), "{field}");
        site.record.lock().unwrap()[field] = before;
    }
    site.record.lock().unwrap()["errors"] = json!(["denied"]);
    assert!(!reconcile().await.unwrap());
    site.record
        .lock()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("errors");
    assert!(reconcile().await.unwrap());
    assert!(reconcile().await.is_err());
    assert_eq!(
        run.receipt(id).await,
        json!({"iid":9,"project_id":42,"id":3358,"assignees":[{"id":912}],"updated_at":UPDATED})
    );
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
    run.finish().await;
}

#[test]
fn gitlab_does_not_replace_an_assignee_or_cross_project_boundaries() {
    let effect = Effect {
        capability: "development.issue.assign".into(),
        target: openemployee_domain::Target {
            connection: Uuid::new_v4(),
            resource: "42/9".into(),
        },
        arguments: [
            ("assignee".into(), json!(912)),
            ("issue_id".into(), json!(3358)),
            ("updated_at".into(), json!(ORIGINAL)),
        ]
        .into(),
    };
    for (key, value) in [
        ("assignees", json!([{"id":88}])),
        ("confidential", json!(true)),
        ("moved_to_id", json!(3359)),
        ("state", json!("closed")),
        ("id", json!(9)),
        ("project_id", json!(43)),
        ("iid", json!(8)),
        ("updated_at", json!(UPDATED)),
    ] {
        let mut current = issue();
        current[key] = value;
        assert!(!can_assign(&current, &effect), "{key}");
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn gitlab_revocation_during_preflight_fences_dispatch(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, false).await;
    run.revoke_preflight("/api/v4/projects/42/issues/9").await;
    assert_eq!(site.writes.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn gitlab_denied_write_is_not_credited_or_repeated(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, false).await;
    run.deny_write("/api/v4/projects/42/issues/9").await;
    assert_eq!(site.writes.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn gitlab_lost_reply_waits_for_complete_evidence_once(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, false).await;
    let route = "/api/v4/projects/42/issues/9";
    let id = run.lost_reply(route).await;
    assert_eq!(
        run.recover_once(&run.runtime, &run.store, id, 1, route)
            .await,
        json!({"iid":9,"project_id":42,"id":3358,"assignees":[{"id":912}],"updated_at":UPDATED})
    );
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn gitlab_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, false).await.0;
    let evidence = run
        .interrupted_read(1, "/api/v4/projects/42/issues/9", "development.issue.read")
        .await;
    assert_eq!(evidence["id"], 3358);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn gitlab_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, false).await;
    let before = site.record.lock().unwrap().clone();
    assert_eq!(run.verified().await["updated_at"], UPDATED);
    run.old_replica_after_write(1, "/api/v4/projects/42/issues/9", before)
        .await;
    assert_eq!(site.writes.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn gitlab_stale_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, false).await.0;
    run.stale_read(
        1,
        "/api/v4/projects/42/issues/9",
        "/updated_at",
        json!("2026-03-15T09:59:00Z"),
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn gitlab_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let run = pending_read(pool, false).await.0;
    let evidence = run
        .retry_worker_read(1, "/api/v4/projects/42/issues/9", "/iid", json!(10))
        .await;
    assert_eq!(evidence["id"], 3358);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn gitlab_withdrawal_during_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, false).await.0;
    run.revoke_read(1, "/api/v4/projects/42/issues/9").await;
}
