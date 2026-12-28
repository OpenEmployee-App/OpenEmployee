use super::*;
use axum::{
    extract::{OriginalUri, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use openemployee_domain::{canonical_json, sha256};
use openemployee_store::Revocable;

const ROLE: &str = include_str!("../../../../../../fixtures/roles/it-architect.json");
const SOURCE: &str = "00000000-0000-4000-8000-000000000008";
const PAGE: &str = "00000000-0000-4000-8000-000000000009";
const EDITOR: &str = "00000000-0000-4000-8000-000000000010";
const TITLE: &str = "Export architecture review";
const KEY: &str = "f%5C%5C%3Ap";

pub(super) fn workflow() -> Value {
    json!({"workspace_id":"00000000-0000-4000-8000-000000000001",
        "bot_id":"00000000-0000-4000-8000-000000000002","database_id":"00000000-0000-4000-8000-000000000003",
        "property_id":KEY,"property_name":"Review",
        "from":{"id":"00000000-0000-4000-8000-000000000004","name":"Draft",
            "group_id":"00000000-0000-4000-8000-000000000005","group_name":"To-do"},
        "to":{"id":"00000000-0000-4000-8000-000000000006","name":"Ready for review",
            "group_id":"00000000-0000-4000-8000-000000000007","group_name":"In progress"}})
}

fn bot() -> Value {
    let w = workflow();
    json!({"object":"user","type":"bot","id":w["bot_id"],"bot":{"workspace_id":w["workspace_id"],
        "workspace_name":"Private company","owner":{"type":"workspace","workspace":true}}})
}

fn schema() -> Value {
    let w = workflow();
    json!({"object":"data_source","id":SOURCE,"in_trash":false,
        "parent":{"type":"database_id","database_id":w["database_id"]},
        "properties":{"Review":{"name":"Review","type":"status","id":KEY,
            "status":{"options":[
                {"id":w["from"]["id"],"name":"Draft","color":"gray"},
                {"id":w["to"]["id"],"name":"Ready for review","color":"green"}
            ],"groups":[
                {"id":w["from"]["group_id"],"name":"To-do","option_ids":[w["from"]["id"]]},
                {"id":w["to"]["group_id"],"name":"In progress","option_ids":[w["to"]["id"]]}
            ]}},"Secret":{"type":"rich_text","id":"other","description":"Private notes"}}})
}

fn page() -> Value {
    let w = workflow();
    json!({"object":"page","id":PAGE,"is_locked":false,"is_archived":false,"in_trash":false,
        "last_edited_time":ORIGINAL,"last_edited_by":{"object":"user","id":EDITOR},
        "parent":{"type":"data_source_id","data_source_id":SOURCE,"database_id":w["database_id"]},
        "properties":{
            "Name":{"type":"title","id":"title","title":[{"type":"text","plain_text":TITLE,"text":{"content":TITLE,"link":null}}]},
            "Review":{"type":"status","id":KEY,"status":{"id":w["from"]["id"],"name":"Draft","color":"gray"}},
            "Secret":{"type":"rich_text","id":"other","rich_text":[{"plain_text":"Private body text"}]}}})
}

fn digest() -> String {
    sha256(&canonical_json(&schema()["properties"]["Review"]))
}
fn properties() -> Value {
    json!({(KEY):{"status":{"id":workflow()["to"]["id"]}}})
}
fn proposal() -> Value {
    json!({"workflow":workflow(),"properties":properties(),"previous_editor":EDITOR,
        "previous_time":ORIGINAL,"page_title":TITLE,"schema_sha256":digest()})
}

struct Site {
    bot: Value,
    schema: Value,
    page: Value,
    requests: Vec<&'static str>,
    patches: Vec<Value>,
    response: StatusCode,
    revoke: Option<(Store, Human, Uuid)>,
    mutate: bool,
}
type Shared = Arc<Mutex<Site>>;

write_faults!(
    write_review,
    "knowledge.page.review",
    |pool| {
        let (run, _) = arrange(pool, StatusCode::OK).await;
        (run, 4, format!("/v1/pages/{PAGE}"))
    },
    |route| route,
    3
);

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_ranged_schema_cannot_authorize_patch(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    run.refuse_partial(2, &format!("/v1/data_sources/{SOURCE}"))
        .await;
    assert!(site.lock().unwrap().patches.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_malformed_continuation_flag_cannot_authorize_patch(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    site.lock().unwrap().schema["has_more"] = json!("true");
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let state = site.lock().unwrap();
    assert_eq!(state.requests.last(), Some(&"schema"));
    assert!(state.patches.is_empty());
}

fn authenticated(headers: &HeaderMap) {
    authenticated_call(headers);
    assert_eq!(headers["notion-version"], "2026-12-01");
}
async fn who(State(site): State<Shared>, headers: HeaderMap) -> Json<Value> {
    authenticated(&headers);
    let mut s = site.lock().unwrap();
    s.requests.push("bot");
    Json(s.bot.clone())
}
async fn source(State(site): State<Shared>, headers: HeaderMap) -> Json<Value> {
    authenticated(&headers);
    let mut s = site.lock().unwrap();
    s.requests.push("schema");
    Json(s.schema.clone())
}
async fn current(
    State(site): State<Shared>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Json<Value> {
    assert_eq!(
        uri.query(),
        Some("filter_properties=title&filter_properties=Review")
    );
    authenticated(&headers);
    let (page, revoke) = {
        let mut s = site.lock().unwrap();
        s.requests.push("page");
        (s.page.clone(), s.revoke.take())
    };
    if let Some((store, human, connection)) = revoke {
        store
            .revoke(&human, Revocable::Connection, connection)
            .await
            .unwrap();
    }
    Json(page)
}
async fn update(
    State(site): State<Shared>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(
        uri.query(),
        Some("filter_properties=title&filter_properties=Review")
    );
    authenticated(&headers);
    let mut s = site.lock().unwrap();
    s.requests.push("patch");
    s.patches.push(body.clone());
    assert_eq!(body, json!({"properties":properties()}));
    if s.mutate {
        let w = workflow();
        s.page["properties"]["Review"]["status"] =
            json!({"id":w["to"]["id"],"name":"Ready for review","color":"green"});
        s.page["last_edited_time"] = json!(UPDATED);
        s.page["last_edited_by"]["id"] = w["bot_id"].clone();
    }
    (
        s.response,
        Json(
            json!({"object":"page","id":PAGE,"properties":properties(),"unrelated":"Private echo"}),
        ),
    )
        .into_response()
}

async fn pending_read(pool: sqlx::PgPool, response: StatusCode) -> (Run, Shared) {
    let site = Arc::new(Mutex::new(Site {
        bot: bot(),
        schema: schema(),
        page: page(),
        requests: vec![],
        patches: vec![],
        revoke: None,
        response,
        mutate: true,
    }));
    let app = Router::new()
        .route("/v1/users/me", get(who))
        .route(&format!("/v1/data_sources/{SOURCE}"), get(source))
        .route(&format!("/v1/pages/{PAGE}"), get(current).patch(update))
        .with_state(site.clone());
    let target = format!("{SOURCE}/{PAGE}");
    let run = Run::start(pool,app,Preset::Notion,"/v1",ROLE,&target,json!([
        {"capability":"knowledge.page.read","resource":target,"arguments":{"workflow":workflow()}},
        {"capability":"knowledge.page.review","resource":target,"arguments":proposal()}
    ])).await;
    (run, site)
}

async fn arrange(pool: sqlx::PgPool, response: StatusCode) -> (Run, Shared) {
    let (run, site) = pending_read(pool, response).await;
    let read = run.verified().await;
    assert_eq!(
        read,
        json!({"data_source_id":SOURCE,"page_id":PAGE,"page_title":TITLE,"previous_time":ORIGINAL,
        "previous_editor":EDITOR,"schema_sha256":digest(),"property_id":KEY,
        "status":{"id":workflow()["from"]["id"],"name":"Draft"},"reviewable":true})
    );
    run.approve().await;
    assert!(site.lock().unwrap().patches.is_empty());
    (run, site)
}

fn receipt() -> Value {
    json!({"data_source_id":SOURCE,"page_id":PAGE,"properties":properties(),
        "property_name":"Review","previous_status":"Draft","status":"Ready for review",
        "schema_sha256":digest(),"last_edited_by":workflow()["bot_id"],"last_edited_time":UPDATED})
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_excludes_workflow_labels_and_prior_reads_from_a_restricted_model(
    pool: sqlx::PgPool,
) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    run.verified().await;
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(json!({"deny_model_sources":[format!("connection.{}",run.connection.simple())]}))
        .bind(run.admin.id())
        .execute(run.store.postgres())
        .await
        .unwrap();
    let lease = run.store.claim_live().await.unwrap().unwrap();
    let plan = run.store.plan_live(&lease).await.unwrap();
    assert!(plan.tools.is_empty());
    assert!(plan.observations.is_empty());
    assert_eq!(site.lock().unwrap().patches.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_review_requires_this_tasks_exact_read(pool: sqlx::PgPool) {
    let (run, site) = pending_read(pool, StatusCode::OK).await;
    let effect = |arguments: Value| -> Effect {
        serde_json::from_value(json!({
            "capability":"knowledge.page.review","arguments":arguments,
            "target":{"connection":run.connection,"resource":format!("{SOURCE}/{PAGE}")}
        }))
        .unwrap()
    };
    let lease = run.store.claim_live().await.unwrap().unwrap();
    assert!(run.store.propose(&lease, effect(proposal())).await.is_err());
    assert!(site.lock().unwrap().requests.is_empty());
    run.store.hold(&lease, "require_page_read").await.unwrap();
    let task = run.store.detail(&run.admin, run.task).await.unwrap().task;
    run.store
        .retry_held(&run.admin, run.task, task.revision)
        .await
        .unwrap();
    let first = run.verified().await;
    assert_eq!(first["page_id"], PAGE);
    let lease = run.store.claim_live().await.unwrap().unwrap();
    for (field, other) in [
        ("previous_editor", json!(PAGE)),
        ("previous_time", json!(UPDATED)),
        ("page_title", json!("Unrelated design")),
        ("schema_sha256", json!("a".repeat(64))),
    ] {
        let mut wrong = proposal();
        wrong[field] = other;
        assert!(
            run.store.propose(&lease, effect(wrong)).await.is_err(),
            "{field}"
        );
    }
    assert!(run.store.propose(&lease, effect(proposal())).await.is_ok());
    assert_eq!(site.lock().unwrap().requests, ["bot", "schema", "page"]);
}

async fn withdraw_reader(run: &Run) {
    let changed = sqlx::query(
        "UPDATE eligible_bindings SET enabled=false
        WHERE capability='knowledge.page.read' AND connection_id=$1",
    )
    .bind(run.connection)
    .execute(run.store.postgres())
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_review_leaves_the_inbox_if_the_reader_is_withdrawn(pool: sqlx::PgPool) {
    let (run, site) = pending_read(pool, StatusCode::OK).await;
    run.verified().await;
    assert_eq!(
        run.step().await,
        Step::AwaitingApproval { task_id: run.task }
    );
    let decisions = || run.store.decisions(&run.admin, Default::default());
    assert_eq!(decisions().await.unwrap().items.len(), 1);
    let review = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .review
        .unwrap();
    withdraw_reader(&run).await;
    assert!(decisions().await.unwrap().items.is_empty());
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .review
            .is_none()
    );
    assert!(
        run.store
            .approve(&run.admin, review.id, &review.digest)
            .await
            .is_err()
    );
    assert_eq!(site.lock().unwrap().requests, ["bot", "schema", "page"]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_review_requires_current_reader_even_after_approval(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    withdraw_reader(&run).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.lock().unwrap().requests, ["bot", "schema", "page"]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_review_requires_current_reader_in_recovery(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::GATEWAY_TIMEOUT).await;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("missing reconciliation");
    };
    let count = site.lock().unwrap().requests.len();
    withdraw_reader(&run).await;
    assert!(
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
            .await
            .is_err()
    );
    let state = site.lock().unwrap();
    assert_eq!(state.requests.len(), count);
    assert_eq!(state.patches.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_reviews_one_existing_status_after_checking_bot_schema_and_page(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    assert_eq!(run.verified().await, receipt());
    run.finish().await;
    let s = site.lock().unwrap();
    assert_eq!(
        s.requests,
        [
            "bot", "schema", "page", "bot", "schema", "page", "patch", "bot", "schema", "page"
        ]
    );
    assert_eq!(s.patches, vec![json!({"properties":properties()})]);
    assert_eq!(
        s.page["properties"]["Secret"],
        page()["properties"]["Secret"]
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_no_patch_after_connection_revocation_during_preflight(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    site.lock().unwrap().revoke = Some((run.store.clone(), run.admin.clone(), run.connection));
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let s = site.lock().unwrap();
    assert_eq!(
        s.requests,
        ["bot", "schema", "page", "bot", "schema", "page"]
    );
    assert!(s.patches.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_holds_a_changed_page_before_dispatch_even_with_the_same_status(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    site.lock().unwrap().page["last_edited_time"] = json!(UPDATED);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(site.lock().unwrap().patches.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_stops_before_content_if_the_connection_identity_changes(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    site.lock().unwrap().bot["id"] = json!(EDITOR);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let s = site.lock().unwrap();
    assert_eq!(s.requests, ["bot", "schema", "page", "bot"]);
    assert!(s.patches.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_no_write_after_schema_drift_even_if_the_old_ids_still_exist(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    site.lock().unwrap().schema["properties"]["Review"]["status"]["options"][1]["description"] =
        json!("New meaning");
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(site.lock().unwrap().patches.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_refuses_a_colliding_property_name_before_patching(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    site.lock().unwrap().schema["properties"][KEY] =
        json!({"type":"status","id":"other","name":KEY});
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let s = site.lock().unwrap();
    assert_eq!(s.requests.last(), Some(&"schema"));
    assert!(s.patches.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_refusal_cannot_be_rescued_by_a_coincidental_page_state(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::CONFLICT).await;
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
    assert_eq!(s.requests.last(), Some(&"patch"));
    assert_eq!(s.patches.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_does_not_credit_an_echo_or_repeat_an_unconfirmed_patch(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    site.lock().unwrap().mutate = false;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("read did not confirm")
    };
    assert!(
        !run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
            .await
            .unwrap()
    );
    assert_eq!(run.step().await, Step::Idle);
    let count = site.lock().unwrap().requests.len();
    run.store
        .revoke(&run.admin, Revocable::Connection, run.connection)
        .await
        .unwrap();
    assert!(
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
            .await
            .is_err()
    );
    let s = site.lock().unwrap();
    assert_eq!(s.requests.len(), count);
    assert_eq!(s.patches.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_reconciles_only_a_later_exact_bot_edit_without_resubmission(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::GATEWAY_TIMEOUT).await;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("lost reply")
    };
    assert_eq!(run.step().await, Step::Idle);
    let reconcile = || {
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
    };
    for (path, value) in [
        ("/last_edited_time", json!(ORIGINAL)),
        ("/last_edited_by/id", json!(EDITOR)),
        ("/id", json!(SOURCE)),
        ("/parent/database_id", json!(EDITOR)),
        ("/parent/data_source_id", json!(EDITOR)),
        ("/is_locked", json!(true)),
        ("/is_archived", json!(true)),
        ("/in_trash", json!(true)),
        (
            "/properties/Review/status/id",
            workflow()["from"]["id"].clone(),
        ),
        ("/properties/Review/status/name", json!("Bypassed")),
        ("/properties/Review/id", json!("other")),
        ("/properties/Name/title/0/plain_text", json!("Other")),
    ] {
        let old = std::mem::replace(site.lock().unwrap().page.pointer_mut(path).unwrap(), value);
        assert!(!reconcile().await.unwrap(), "{path}");
        *site.lock().unwrap().page.pointer_mut(path).unwrap() = old;
    }
    site.lock().unwrap().bot["bot"]["workspace_id"] = json!(PAGE);
    assert!(!reconcile().await.unwrap());
    site.lock().unwrap().bot = bot();
    site.lock().unwrap().schema["properties"]["Review"]["status"]["groups"][1]["name"] =
        json!("Done");
    assert!(!reconcile().await.unwrap());
    site.lock().unwrap().schema = schema();
    assert!(reconcile().await.unwrap());
    assert!(reconcile().await.is_err());
    assert_eq!(run.receipt(attempt_id).await, receipt());
    assert_eq!(site.lock().unwrap().patches.len(), 1);
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_interrupted_dispatch_rejects_late_and_partial_readbacks(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    let route = &format!("/v1/pages/{PAGE}");
    let (runtime, db, id) = run.interrupted(4, route).await;
    assert_eq!(
        run.recover_once(&runtime, &db, id, 3, route).await,
        receipt()
    );
    assert_eq!(site.lock().unwrap().patches.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, StatusCode::OK).await.0;
    let evidence = run
        .interrupted_read(3, &format!("/v1/pages/{PAGE}"), "knowledge.page.read")
        .await;
    assert_eq!(evidence["page_id"], PAGE);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    let before = site.lock().unwrap().page.clone();
    assert_eq!(run.verified().await, receipt());
    run.old_replica_after_write(3, &format!("/v1/pages/{PAGE}"), before)
        .await;
    assert_eq!(site.lock().unwrap().patches.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_same_time_status_conflict_after_a_read(pool: sqlx::PgPool) {
    let (run, site) = pending_read(pool, StatusCode::OK).await;
    run.stale_read(
        3,
        &format!("/v1/pages/{PAGE}"),
        "/properties/Review/status",
        json!({"id":workflow()["to"]["id"],"name":"Ready for review","color":"green"}),
    )
    .await;
    assert!(site.lock().unwrap().patches.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_same_time_status_conflict_after_a_confirmed_edit(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    assert_eq!(run.verified().await, receipt());
    let mut conflict = site.lock().unwrap().page.clone();
    conflict["last_edited_time"] = json!("2026-03-15T11:01:00+01:00");
    conflict["properties"]["Review"]["status"] = page()["properties"]["Review"]["status"].clone();
    let mut other_editor = site.lock().unwrap().page.clone();
    other_editor["last_edited_by"]["id"] = json!(EDITOR);
    let mut renamed = site.lock().unwrap().page.clone();
    renamed["properties"]["Name"]["title"] = json!([{"type":"text","plain_text":"Replacement","text":{"content":"Replacement","link":null}}]);
    for replica in [conflict, other_editor, renamed] {
        run.old_replica_after_write(3, &format!("/v1/pages/{PAGE}"), replica)
            .await;
    }
    assert_eq!(site.lock().unwrap().patches.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_stale_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, StatusCode::OK).await.0;
    run.stale_read(
        3,
        &format!("/v1/pages/{PAGE}"),
        "/last_edited_time",
        json!("2026-03-15T09:59:00Z"),
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let run = pending_read(pool, StatusCode::OK).await.0;
    let evidence = run
        .retry_worker_read(
            3,
            &format!("/v1/pages/{PAGE}"),
            "/id",
            json!("00000000-0000-4000-8000-000000000011"),
        )
        .await;
    assert_eq!(evidence["page_id"], PAGE);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn notion_withdrawal_during_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, StatusCode::OK).await.0;
    run.revoke_read(3, &format!("/v1/pages/{PAGE}")).await;
}
