use super::*;
use axum::{
    extract::State,
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use std::sync::atomic::{AtomicUsize, Ordering};

const PROJECT: &str = include_str!("../../../../../../fixtures/roles/project-coordination.json");
const TARGET: &str = "321/765/9hx";
const V1: i64 = 1_730_000_000_123;
const V2: i64 = 1_730_000_004_571;
const V3: i64 = 1_730_000_010_837;
const STATUS: &str = "p321_Status";
const HOUR: i64 = 3_600_000;

fn task() -> Value {
    json!({"id":"9hx","team_id":"321","list":{"id":"765","access":true},"name":"Supplier handoff",
        "status":{"id":STATUS,"type":"custom","status":"In progress"},"custom_item_id":0,
        "permission_level":"create","archived":false,"date_closed":null,"date_done":null,
        "description":"Private note","date_updated":V1.to_string(),"locations":[],"assignees":[],
        "group_assignees":[],"time_estimate":HOUR.to_string(),"watchers":[{"email":"private@example.invalid"}],
        "custom_fields":[{"value":"sensitive"}],"attachments":[{"url":"https://private.invalid"}]})
}

#[derive(Default)]
struct Project {
    task: Mutex<Value>,
    members: Mutex<Vec<Value>>,
    reads: AtomicUsize,
    membership_checks: AtomicUsize,
    writes: Mutex<Vec<Value>>,
    move_during_lookup: bool,
    revoke_during_lookup: Mutex<Option<(Store, Human, Uuid)>>,
    timeout: bool,
}

type Shared = Arc<Project>;

async fn get_task(State(project): State<Shared>, headers: HeaderMap, uri: Uri) -> Json<Value> {
    authenticated_call(&headers);
    assert!(uri.query().is_none());
    project.reads.fetch_add(1, Ordering::SeqCst);
    Json(project.task.lock().unwrap().clone())
}

async fn members(State(project): State<Shared>, headers: HeaderMap) -> Json<Value> {
    authenticated_call(&headers);
    assert_eq!(headers["cache-control"], "no-cache");
    project.membership_checks.fetch_add(1, Ordering::SeqCst);
    let revoke = project.revoke_during_lookup.lock().unwrap().take();
    if let Some((db, admin, connection)) = revoke {
        db.revoke(
            &admin,
            openemployee_store::Revocable::Connection,
            connection,
        )
        .await
        .unwrap();
    }
    if project.move_during_lookup {
        project.task.lock().unwrap()["list"]["id"] = json!("111");
    }
    Json(json!({"members":project.members.lock().unwrap().clone()}))
}

async fn put_task(
    State(project): State<Shared>,
    headers: HeaderMap,
    uri: Uri,
    Json(change): Json<Value>,
) -> Response {
    authenticated_call(&headers);
    assert!(uri.query().is_none());
    let mut writes = project.writes.lock().unwrap();
    let mut data = project.task.lock().unwrap();
    writes.push(change.clone());
    match writes.len() {
        1 => {
            assert_eq!(change, json!({"assignees":{"add":[812],"rem":[]}}));
            data["date_updated"] = json!(V2);
            data["assignees"] = json!([{"id":812,"email":"private@example.invalid"}]);
        }
        2 => {
            assert_eq!(change, json!({"time_estimate":2*HOUR}));
            data["date_updated"] = json!(V3.to_string());
            data["time_estimate"] = json!(2 * HOUR);
            if project.timeout {
                // The write reached ClickUp. The first read-back is a stale
                // replica with the expected estimate but the wrong assignee.
                data["assignees"] = json!([{"id":817}]);
                return StatusCode::GATEWAY_TIMEOUT.into_response();
            }
        }
        _ => panic!("unexpected write replay"),
    }
    // Do not use this echo to establish the result, even on HTTP 200.
    Json(json!({"id":"wrong-echo"})).into_response()
}

async fn pending_read(pool: sqlx::PgPool, mut fixture: Project, effort: i64) -> (Run, Shared) {
    fixture.task = Mutex::new(task());
    fixture.members = Mutex::new(vec![json!({"id":812,"email":"private@example.invalid"})]);
    let project = Arc::new(fixture);
    let app = Router::new()
        .route("/api/v2/task/9hx", get(get_task).put(put_task))
        .route("/api/v2/task/9hx/member", get(members))
        .with_state(project.clone());
    let run=Run::start(pool,app,Preset::Clickup,"/api/v2",PROJECT,TARGET,json!([
        {"capability":"project.task.read","resource":TARGET,"arguments":{}},
        {"capability":"project.task.assign","resource":TARGET,
            "arguments":{"assignee":812,"estimate_ms":effort,"status_id":STATUS,"updated_ms":V1}},
        {"capability":"project.task.estimate","resource":TARGET,
            "arguments":{"assignee":812,"estimate_ms":2*HOUR,"previous_estimate_ms":HOUR,"status_id":STATUS,"updated_ms":V2}}
    ])).await;
    (run, project)
}

async fn arrange(pool: sqlx::PgPool, fixture: Project, effort: i64) -> (Run, Shared) {
    let (run, project) = pending_read(pool, fixture, effort).await;
    assert_eq!(
        run.verified().await,
        json!({"workspace":"321","list":"765","id":"9hx",
        "name":"Supplier handoff","status":"In progress","status_id":STATUS,"assignee":null,
        "updated_ms":V1,"estimate_ms":HOUR})
    );
    (run, project)
}

fn receipt(updated: i64, estimate: i64) -> Value {
    json!({"workspace":"321","list":"765","id":"9hx","status_id":STATUS,
        "assignee":812,"updated_ms":updated,"estimate_ms":estimate})
}

write_faults!(write_assign, "project.task.assign", |pool| {
    let (run, _) = arrange(pool, Project::default(), HOUR).await;
    run.approve().await;
    (run, 4, "/api/v2/task/9hx".into())
});

write_faults!(write_estimate, "project.task.estimate", |pool| {
    let (run, _) = arrange(pool, Project::default(), HOUR).await;
    run.approve().await;
    assert_eq!(run.verified().await, receipt(V2, HOUR));
    run.approve().await;
    (run, 4, "/api/v2/task/9hx".into())
});

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn clickup_membership_revocation_stops_reopening_the_task(pool: sqlx::PgPool) {
    let (run, project) = arrange(pool, Project::default(), HOUR).await;
    run.approve().await;
    *project.revoke_during_lookup.lock().unwrap() =
        Some((run.store.clone(), run.admin.clone(), run.connection));
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(project.reads.load(Ordering::SeqCst), 2);
    assert_eq!(project.membership_checks.load(Ordering::SeqCst), 1);
    assert!(project.writes.lock().unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn clickup_checks_task_membership_and_reviewed_effort_before_each_write(pool: sqlx::PgPool) {
    let (run, project) = arrange(pool, Project::default(), HOUR).await;
    run.approve().await;
    assert!(project.writes.lock().unwrap().is_empty());
    assert_eq!(run.verified().await, receipt(V2, HOUR));
    run.approve().await;
    assert_eq!(project.writes.lock().unwrap().len(), 1);
    assert_eq!(run.verified().await, receipt(V3, 2 * HOUR));
    run.finish().await;
    assert_eq!(project.membership_checks.load(Ordering::SeqCst), 2);
    assert_eq!(project.reads.load(Ordering::SeqCst), 7);
    assert_eq!(
        *project.writes.lock().unwrap(),
        [
            json!({"assignees":{"add":[812],"rem":[]}}),
            json!({"time_estimate":2*HOUR})
        ]
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn clickup_interrupted_estimate_requires_the_reviewed_assignee(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, Project::default(), HOUR).await;
    run.approve().await;
    assert_eq!(run.verified().await, receipt(V2, HOUR));
    run.approve().await;
    let route = "/api/v2/task/9hx";
    let (runtime, db, id) = run.interrupted(4, route).await;
    site.task.lock().unwrap()["assignees"][0]["id"] = json!(817);
    assert!(
        !runtime
            .reconcile(&db, &run.admin, id, Some(&run.key))
            .await
            .unwrap()
    );
    site.task.lock().unwrap()["assignees"][0]["id"] = json!(812);
    assert_eq!(
        run.recover_once(&runtime, &db, id, 1, route).await,
        receipt(V3, 2 * HOUR)
    );
    assert_eq!(site.writes.lock().unwrap().len(), 2);
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn clickup_refuses_an_effort_level_outside_this_binding(pool: sqlx::PgPool) {
    let (run, project) = arrange(pool, Project::default(), 3 * HOUR).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(project.reads.load(Ordering::SeqCst), 1);
    assert!(project.writes.lock().unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn clickup_move_between_preflight_and_dispatch_requires_review(pool: sqlx::PgPool) {
    let (run, project) = arrange(
        pool,
        Project {
            move_during_lookup: true,
            ..Default::default()
        },
        HOUR,
    )
    .await;
    run.approve().await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(project.writes.lock().unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn clickup_membership_is_not_carried_across_reviewed_actions(pool: sqlx::PgPool) {
    let (run, project) = arrange(pool, Project::default(), HOUR).await;
    run.approve().await;
    run.verified().await;
    run.approve().await;
    *project.members.lock().unwrap() = vec![json!({"id":813})];
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(project.membership_checks.load(Ordering::SeqCst), 2);
    assert_eq!(project.writes.lock().unwrap().len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn clickup_reconciles_an_uncertain_estimate_without_resubmitting_it(pool: sqlx::PgPool) {
    let (run, project) = arrange(
        pool,
        Project {
            timeout: true,
            ..Default::default()
        },
        HOUR,
    )
    .await;
    run.approve().await;
    run.verified().await;
    run.approve().await;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("a different assignee must block")
    };
    assert_eq!(run.step().await, Step::Idle);
    let reconcile = || {
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
    };
    assert!(!reconcile().await.unwrap());
    project.task.lock().unwrap()["assignees"] = json!([{"id":812}]);
    for (field, value) in [
        ("team_id", json!("322")),
        ("date_updated", json!(V2)),
        ("time_estimate", json!(HOUR)),
        ("assignees", json!([{"id":812},{"id":1001}])),
        ("status", json!({"id":"new","type":"custom"})),
    ] {
        let before = std::mem::replace(&mut project.task.lock().unwrap()[field], value);
        assert!(!reconcile().await.unwrap(), "{field}");
        project.task.lock().unwrap()[field] = before;
    }
    assert!(reconcile().await.unwrap());
    assert!(reconcile().await.is_err());
    assert_eq!(run.receipt(attempt_id).await, receipt(V3, 2 * HOUR));
    assert_eq!(project.writes.lock().unwrap().len(), 2);
    assert_eq!(project.membership_checks.load(Ordering::SeqCst), 2);
}

#[test]
fn clickup_assignment_refuses_other_owners_shared_or_completed_work_and_stale_estimates() {
    use super::super::clickup::can_change;
    let effect = Effect {
        capability: "project.task.assign".into(),
        target: openemployee_domain::Target {
            connection: Uuid::new_v4(),
            resource: TARGET.into(),
        },
        arguments: serde_json::from_value(json!({"assignee":812,"status_id":STATUS,
            "updated_ms":V1,"estimate_ms":HOUR}))
        .unwrap(),
    };
    for (pointer, value) in [
        ("/assignees", json!([{"id":91}])),
        ("/group_assignees", json!([{"id":72}])),
        ("/custom_item_id", json!(1)),
        ("/archived", json!(true)),
        ("/permission_level", json!("read")),
        ("/list/access", json!(false)),
        ("/id", json!("other4")),
        ("/status/type", json!("done")),
        ("/date_done", json!(V1)),
        ("/date_updated", json!(V2)),
        ("/time_estimate", json!(2 * HOUR)),
        ("/time_estimate", json!(null)),
        ("/locations", json!([{"id":"111"}])),
    ] {
        let mut edited = task();
        *edited.pointer_mut(pointer).unwrap() = value;
        assert!(!can_change(&edited, &effect), "{pointer}");
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn clickup_interrupted_dispatch_rejects_late_and_partial_readbacks(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, Project::default(), HOUR).await;
    run.approve().await;
    let route = "/api/v2/task/9hx";
    let (runtime, db, id) = run.interrupted(4, route).await;
    assert_eq!(
        run.recover_once(&runtime, &db, id, 1, route).await,
        receipt(V2, HOUR)
    );
    assert_eq!(site.writes.lock().unwrap().len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn clickup_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, Project::default(), HOUR).await.0;
    let evidence = run
        .interrupted_read(1, "/api/v2/task/9hx", "project.task.read")
        .await;
    assert_eq!(evidence["id"], "9hx");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn clickup_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, project) = arrange(pool, Project::default(), HOUR).await;
    run.approve().await;
    assert_eq!(run.verified().await, receipt(V2, HOUR));
    let assigned = project.task.lock().unwrap().clone();
    run.approve().await;
    assert_eq!(run.verified().await, receipt(V3, 2 * HOUR));
    run.old_replica_after_write(1, "/api/v2/task/9hx", assigned)
        .await;
    assert_eq!(project.writes.lock().unwrap().len(), 2);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn clickup_stale_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, Project::default(), HOUR).await.0;
    run.stale_read(1, "/api/v2/task/9hx", "/date_updated", json!(V1 - 1))
        .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn clickup_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let run = pending_read(pool, Project::default(), HOUR).await.0;
    let evidence = run
        .retry_worker_read(1, "/api/v2/task/9hx", "/id", json!("9hy"))
        .await;
    assert_eq!(evidence["id"], "9hx");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn clickup_withdrawal_during_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, Project::default(), HOUR).await.0;
    run.revoke_read(1, "/api/v2/task/9hx").await;
}
