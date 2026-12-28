use super::*;
use axum::{
    extract::{OriginalUri, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use openemployee_store::Revocable;

const ROLE: &str = include_str!("../../../../../../fixtures/roles/project-coordination.json");
const BASE: &str = "app00000000000001";
const TABLE: &str = "tbl00000000000002";
const RECORD: &str = "rec00000000000003";
const TARGET: &str = "app00000000000001/tbl00000000000002/rec00000000000003";
const ACTOR: &str = "usr00000000000001";
const PREVIOUS: &str = "usr00000000000002";
const NAME: &str = "fld00000000000001";
const RISK: &str = "fld00000000000002";
const MARKER: &str = "fld00000000000003";
const EDITED: &str = "fld00000000000004";
const EDITOR: &str = "fld00000000000005";
const TITLE: &str = "Data warehouse cutover";
const CREATED: &str = "2026-03-09T12:00:00.000Z";

pub(super) fn transition() -> Value {
    json!({"actor":ACTOR,"table":"Delivery",
        "title":{"id":NAME,"name":"Project"},
        "risk":{"id":RISK,"name":"Schedule risk"},
        "marker":{"id":MARKER,"name":"Review receipt"},
        "edited":{"id":EDITED,"name":"Last changed"},
        "editor":{"id":EDITOR,"name":"Changed by"},
        "from":{"id":"sel00000000000001","name":"On track"},
        "to":{"id":"sel00000000000002","name":"At risk"}})
}

fn schema() -> Value {
    let t = transition();
    json!({"tables":[{"id":TABLE,"name":"Delivery","primaryFieldId":NAME,
    "fields":[
        {"id":NAME,"name":"Project","type":"singleLineText"},
        {"id":RISK,"name":"Schedule risk","type":"singleSelect","options":{"choices":[t["from"],t["to"]]}},
        {"id":MARKER,"name":"Review receipt","type":"singleLineText"},
        {"id":EDITED,"name":"Last changed","type":"lastModifiedTime","options":{"isValid":true,
            "result":{"type":"dateTime"},"referencedFieldIds":[RISK,MARKER]}},
        {"id":EDITOR,"name":"Changed by","type":"lastModifiedBy"},
        {"id":"fld00000000000019","name":"Private notes","type":"richText"}
    ]}]})
}

fn row() -> Value {
    json!({"records":[{"id":RECORD,"createdTime":CREATED,
        "fields":{(NAME):TITLE,(RISK):"On track",(EDITED):ORIGINAL,
            (EDITOR):{"id":PREVIOUS,"email":"private@example.invalid"}}}]})
}

// Use the receipt in the actual model input. The fixture does not know the
// current read attempt ID or schema digest before the worker takes its turn.
pub(super) async fn model(Json(mut body): Json<Value>) -> Json<Value> {
    let mut plan: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    if plan["observations"].as_array().unwrap().len() == 1 {
        let read = &plan["observations"][0];
        let value = &read["evidence"];
        let mut args = json!({"transition":transition(),"proof":read["attempt_id"],
            "fields":value["proposed_fields"],"title":value["title"],"previous_actor":value["previous_actor"],
            "previous_time":value["previous_time"],"created_time":value["created_time"],"schema_sha256":value["schema_sha256"]});
        if plan["request"]["steps"][1]["forge"] == true {
            let other = Uuid::new_v4();
            args["proof"] = json!(other);
            args["fields"][MARKER] = json!(format!("oe-risk-{other}"));
        }
        plan["request"]["steps"][1]["arguments"] = args;
        body["messages"][1]["content"] = json!(plan.to_string());
    }
    fixture_model(Json(body)).await
}

struct Site {
    identity: Value,
    meta: Value,
    data: Value,
    calls: Vec<&'static str>,
    patches: Vec<Value>,
    response: StatusCode,
    apply: bool,
    revoke: Option<(Store, Human, Uuid)>,
}
type Shared = Arc<Mutex<Site>>;

write_faults!(
    write_risk,
    "project.risk.update",
    |pool| {
        let (run, _, _) = setup(pool, false).await;
        (run, 4, format!("/v0/{TARGET}"))
    },
    |_| format!("/v0/{BASE}/{TABLE}"),
    3
);

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_ranged_record_cannot_authorize_patch(pool: sqlx::PgPool) {
    let (run, site, _) = setup(pool, false).await;
    run.refuse_partial(3, &format!("/v0/{BASE}/{TABLE}")).await;
    assert!(site.lock().unwrap().patches.is_empty());
}

async fn who(State(site): State<Shared>, headers: HeaderMap) -> Json<Value> {
    authenticated_call(&headers);
    let mut s = site.lock().unwrap();
    s.calls.push("identity");
    Json(s.identity.clone())
}

async fn tables(State(site): State<Shared>, headers: HeaderMap) -> Json<Value> {
    authenticated_call(&headers);
    let mut s = site.lock().unwrap();
    s.calls.push("schema");
    Json(s.meta.clone())
}

async fn records(
    State(site): State<Shared>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Json<Value> {
    authenticated_call(&headers);
    let params: Vec<_> = url::form_urlencoded::parse(uri.query().unwrap().as_bytes())
        .into_owned()
        .collect();
    assert_eq!(
        params,
        vec![
            (
                "filterByFormula".to_owned(),
                format!("RECORD_ID()='{RECORD}'")
            ),
            ("returnFieldsByFieldId".into(), "true".into()),
            ("pageSize".into(), "2".into()),
            ("fields[]".into(), NAME.into()),
            ("fields[]".into(), RISK.into()),
            ("fields[]".into(), MARKER.into()),
            ("fields[]".into(), EDITED.into()),
            ("fields[]".into(), EDITOR.into()),
        ]
    );
    let (value, revoke) = {
        let mut s = site.lock().unwrap();
        s.calls.push("list");
        (s.data.clone(), s.revoke.take())
    };
    if let Some((store, user, id)) = revoke {
        store
            .revoke(&user, Revocable::Connection, id)
            .await
            .unwrap();
    }
    Json(value)
}

async fn update(
    State(site): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    authenticated_call(&headers);
    let mut s = site.lock().unwrap();
    s.calls.push("patch");
    s.patches.push(body.clone());
    assert_eq!(
        body,
        json!({"fields":{(RISK):"At risk",(MARKER):body["fields"][MARKER]},
        "typecast":false,"returnFieldsByFieldId":true})
    );
    if s.apply {
        let cells = &mut s.data["records"][0]["fields"];
        cells[RISK] = json!("At risk");
        cells[MARKER] = body["fields"][MARKER].clone();
        cells[EDITED] = json!(UPDATED);
        cells[EDITOR] = json!({"id":ACTOR,"name":"Private actor name"});
    }
    (
        s.response,
        Json(json!({"id":RECORD,"fields":body["fields"],"notes":"Private echo"})),
    )
        .into_response()
}

async fn pending_read(pool: sqlx::PgPool, forge: bool) -> (Run, Shared) {
    let site = Arc::new(Mutex::new(Site {
        identity: json!({"id":ACTOR,"email":"private@example.invalid",
            "scopes":["data.records:read","schema.bases:read","data.records:write"]}),
        meta: schema(),
        data: row(),
        calls: vec![],
        patches: vec![],
        response: StatusCode::OK,
        apply: true,
        revoke: None,
    }));
    let app = Router::new()
        .route("/v0/meta/whoami", get(who))
        .route(&format!("/v0/meta/bases/{BASE}/tables"), get(tables))
        .route(&format!("/v0/{BASE}/{TABLE}"), get(records))
        .route(&format!("/v0/{TARGET}"), axum::routing::patch(update))
        .with_state(site.clone());
    let run=Run::start(pool,app,Preset::Airtable,"/v0",ROLE,TARGET,json!([
        {"capability":"project.task.read","resource":TARGET,"arguments":{"transition":transition()}},
        {"capability":"project.risk.update","resource":TARGET,"forge":forge}
    ])).await;
    (run, site)
}

async fn setup(pool: sqlx::PgPool, forge: bool) -> (Run, Shared, Value) {
    let (run, site) = pending_read(pool, forge).await;
    let read = run.verified().await;
    let proof = read["proof"].as_str().unwrap();
    assert_eq!(
        read["proposed_fields"],
        json!({(RISK):"At risk",(MARKER):format!("oe-risk-{proof}")})
    );
    assert_eq!(read["title"], TITLE);
    assert_eq!(read["previous_actor"], PREVIOUS);
    assert_eq!(read["risk"], "On track");
    assert_eq!(read["eligible"], true);
    assert!(!read.to_string().contains("private"));
    if !forge {
        run.approve().await;
    }
    assert!(site.lock().unwrap().patches.is_empty());
    (run, site, read)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_records_a_reviewed_project_risk_with_one_verified_marker(pool: sqlx::PgPool) {
    let (run, site, read) = setup(pool, false).await;
    let receipt = run.verified().await;
    assert_eq!(
        receipt,
        json!({"base":BASE,"table":TABLE,"record":RECORD,"fields":read["proposed_fields"],
        "schema_sha256":read["schema_sha256"],"previous_risk":"On track","risk":"At risk",
        "editor":ACTOR,"modified":UPDATED})
    );
    run.finish().await;
    let s = site.lock().unwrap();
    assert_eq!(
        s.calls,
        [
            "identity", "schema", "list", "identity", "schema", "list", "patch", "identity",
            "schema", "list"
        ]
    );
    assert_eq!(s.patches.len(), 1);
    assert_eq!(s.patches[0]["fields"], read["proposed_fields"]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_requires_the_current_tasks_verified_read_before_approval(pool: sqlx::PgPool) {
    let (run, site, _) = setup(pool, true).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let detail = run.store.detail(&run.admin, run.task).await.unwrap();
    assert!(detail.review.is_none());
    assert_eq!(site.lock().unwrap().calls, ["identity", "schema", "list"]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_refuses_changed_table_schema_even_with_the_same_status_label(pool: sqlx::PgPool) {
    let (run, site, _) = setup(pool, false).await;
    site.lock().unwrap().meta["tables"][0]["fields"][1]["options"]["choices"][1]["id"] =
        json!("sel00000000000009");
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let s = site.lock().unwrap();
    assert_eq!(s.calls.last(), Some(&"schema"));
    assert!(s.patches.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_intervening_record_edit_cancels_the_write(pool: sqlx::PgPool) {
    let (run, site, _) = setup(pool, false).await;
    site.lock().unwrap().data["records"][0]["fields"][EDITED] = json!(UPDATED);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(site.lock().unwrap().patches.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_does_not_overwrite_a_preexisting_marker(pool: sqlx::PgPool) {
    let (run, site, _) = setup(pool, false).await;
    site.lock().unwrap().data["records"][0]["fields"][MARKER] = json!("prior review");
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(site.lock().unwrap().patches.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_revocation_during_the_scoped_list_stops_the_patch(pool: sqlx::PgPool) {
    let (run, site, _) = setup(pool, false).await;
    site.lock().unwrap().revoke = Some((run.store.clone(), run.admin.clone(), run.connection));
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(site.lock().unwrap().patches.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_rechecks_the_separate_read_binding_after_approval(pool: sqlx::PgPool) {
    let (run, site, _) = setup(pool, false).await;
    revoke_read(&run).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let s = site.lock().unwrap();
    assert_eq!(s.calls, ["identity", "schema", "list"]);
    assert!(s.patches.is_empty());
}

async fn revoke_read(run: &Run) {
    let binding:Uuid=sqlx::query_scalar("SELECT id FROM eligible_bindings WHERE connection_id=$1 AND capability='project.task.read'")
        .bind(run.connection).fetch_one(run.store.postgres()).await.unwrap();
    run.store
        .revoke(&run.admin, Revocable::Binding, binding)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_denial_cannot_be_replaced_by_a_coincidental_state(pool: sqlx::PgPool) {
    let (run, site, _) = setup(pool, false).await;
    site.lock().unwrap().response = StatusCode::FORBIDDEN;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .len(),
        1
    );
    let s = site.lock().unwrap();
    assert_eq!(s.patches.len(), 1);
    assert_eq!(s.calls.last(), Some(&"patch"));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_reconciles_only_the_exact_marked_edit_without_repeating_the_patch(
    pool: sqlx::PgPool,
) {
    let (run, site, read) = setup(pool, false).await;
    site.lock().unwrap().response = StatusCode::GATEWAY_TIMEOUT;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("lost reply")
    };
    assert_eq!(run.step().await, Step::Idle);
    let reconcile = || {
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
    };
    let expected = site.lock().unwrap().data.clone();
    for (key, value) in [
        (NAME, json!("Other task")),
        (RISK, json!("On track")),
        (MARKER, json!("another attempt")),
        (EDITOR, json!({"id":PREVIOUS})),
        (EDITED, json!(ORIGINAL)),
        ("fld00000000000019", json!("Private data")),
    ] {
        let mut data = expected.clone();
        data["records"][0]["fields"][key] = value;
        site.lock().unwrap().data = data;
        assert!(!reconcile().await.unwrap(), "{key}");
    }
    for (path, wrong) in [
        ("/records/0/id", json!("rec00000000000004")),
        ("/records/0/createdTime", json!(UPDATED)),
        ("/records", json!([])),
        (
            "/records",
            json!([expected["records"][0], expected["records"][0]]),
        ),
    ] {
        let mut data = expected.clone();
        *data.pointer_mut(path).unwrap() = wrong;
        site.lock().unwrap().data = data;
        assert!(!reconcile().await.unwrap(), "{path}");
    }
    let mut partial = expected.clone();
    partial["offset"] = json!("another page");
    site.lock().unwrap().data = partial;
    assert!(!reconcile().await.unwrap());
    site.lock().unwrap().data = expected;
    site.lock().unwrap().identity["id"] = json!(PREVIOUS);
    assert!(!reconcile().await.unwrap());
    site.lock().unwrap().identity["id"] = json!(ACTOR);
    for (path, wrong) in [
        ("/tables/0/id", json!("tbl00000000000005")),
        ("/tables/0/name", json!("Other")),
        ("/tables/0/fields/1/type", json!("singleLineText")),
        (
            "/tables/0/fields/1/options/choices/0/id",
            json!("sel00000000000007"),
        ),
        ("/tables/0/fields/2/name", json!("Notes")),
        (
            "/tables/0/fields/3/options/referencedFieldIds",
            json!([NAME]),
        ),
        ("/tables/0/fields/5/name", json!(RISK)),
    ] {
        let mut changed = schema();
        *changed.pointer_mut(path).unwrap() = wrong;
        site.lock().unwrap().meta = changed;
        assert!(!reconcile().await.unwrap(), "{path}");
    }
    site.lock().unwrap().meta = schema();
    assert!(reconcile().await.unwrap());
    assert!(reconcile().await.is_err());
    assert_eq!(
        run.receipt(attempt_id).await["fields"],
        read["proposed_fields"]
    );
    assert_eq!(site.lock().unwrap().patches.len(), 1);
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_does_not_trust_an_echo_or_reconcile_after_revocation(pool: sqlx::PgPool) {
    let (run, site, _) = setup(pool, false).await;
    site.lock().unwrap().apply = false;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("no independent edit")
    };
    assert_eq!(run.step().await, Step::Idle);
    assert!(
        !run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
            .await
            .unwrap()
    );
    let before = site.lock().unwrap().calls.len();
    revoke_read(&run).await;
    assert!(
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
            .await
            .is_err()
    );
    let s = site.lock().unwrap();
    assert_eq!(s.calls.len(), before);
    assert_eq!(s.patches.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_requires_matching_write_scope_before_loading_record_content(pool: sqlx::PgPool) {
    let (run, site, _) = setup(pool, false).await;
    site.lock().unwrap().identity["scopes"] = json!(["schema.bases:read", "data.records:read"]);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let s = site.lock().unwrap();
    assert_eq!(s.calls, ["identity", "schema", "list", "identity"]);
    assert!(s.patches.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_interrupted_dispatch_rejects_late_and_partial_readbacks(pool: sqlx::PgPool) {
    let (run, site, read) = setup(pool, false).await;
    let route = &format!("/v0/{BASE}/{TABLE}");
    let (runtime, db, id) = run.interrupted(4, &format!("/v0/{TARGET}")).await;
    assert_eq!(
        run.recover_once(&runtime, &db, id, 3, route).await,
        json!({"base":BASE,"table":TABLE,"record":RECORD,"fields":read["proposed_fields"],"schema_sha256":read["schema_sha256"],"previous_risk":"On track","risk":"At risk","editor":ACTOR,"modified":UPDATED})
    );
    assert_eq!(site.lock().unwrap().patches.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, false).await.0;
    let evidence = run
        .interrupted_read(3, &format!("/v0/{BASE}/{TABLE}"), "project.task.read")
        .await;
    assert_eq!(evidence["title"], TITLE);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, site, _) = setup(pool, false).await;
    let before = site.lock().unwrap().data.clone();
    assert_eq!(run.verified().await["modified"], UPDATED);
    run.old_replica_after_write(3, &format!("/v0/{BASE}/{TABLE}"), before)
        .await;
    assert_eq!(site.lock().unwrap().patches.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_stale_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, false).await.0;
    run.stale_read(
        3,
        &format!("/v0/{BASE}/{TABLE}"),
        &format!("/records/0/fields/{EDITED}"),
        json!("2026-03-15T09:59:00Z"),
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let run = pending_read(pool, false).await.0;
    let evidence = run
        .retry_worker_read(
            3,
            &format!("/v0/{BASE}/{TABLE}"),
            "/records/0/id",
            json!("rec00000000000004"),
        )
        .await;
    assert_eq!(evidence["title"], TITLE);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn airtable_withdrawal_during_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, false).await.0;
    run.revoke_read(3, &format!("/v0/{BASE}/{TABLE}")).await;
}
