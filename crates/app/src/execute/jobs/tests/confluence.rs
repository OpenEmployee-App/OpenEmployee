use super::*;
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use openemployee_domain::{presets::jobs::confluence::KEY, sha256};
use std::collections::BTreeMap;

const ROLE: &str = include_str!("../../../../../../fixtures/roles/it-architect.json");
const ROOT: &str = "/ex/confluence/00000000-0000-4000-8000-000000000081/wiki/api/v2";
const TITLE: &str = "Account export";
const CONTENT: &str =
    "<h2>Export &amp; retention</h2><p>Keep approved records for thirty days.</p>";

fn digest() -> String {
    sha256(CONTENT.as_bytes())
}
fn review() -> Value {
    json!({"page_version":11,"storage_sha256":digest(),"result":"needs_revision","reference":"REV-14"})
}
fn proposal() -> Value {
    json!({"property_id":"87","page_title":TITLE,"previous_version":7,"new_version":8,
        "previous_review":{"result":"unreviewed"},"review":review()})
}
fn page() -> Value {
    json!({"id":"34","spaceId":"12","status":"current","title":TITLE,"ownerId":"private account",
        "version":{"number":11,"message":"Private context","authorId":"private author"},
        "body":{"storage":{"representation":"storage","value":CONTENT},"view":{"value":"private derived rendition"}},
        "properties":{"meta":{"hasMore":false},"_links":{},"results":[
            {"id":"35","key":"another.app","value":{"private":"do not copy"}},
            {"id":"87","key":KEY,"version":{"number":7},"value":{"result":"unreviewed"}}]}})
}

struct Wiki {
    page: Value,
    reads: usize,
    writes: Vec<Value>,
    response: StatusCode,
    acknowledge: bool,
    revoke_read: Option<(usize, Store, Human, Uuid)>,
}
type Shared = Arc<Mutex<Wiki>>;

async fn current(
    State(wiki): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    authenticated_call(&headers);
    assert_eq!(
        query,
        BTreeMap::from([
            ("body-format".into(), "storage".into()),
            ("status".into(), "current".into()),
            ("include-properties".into(), "true".into())
        ])
    );
    let (page, revoke) = {
        let mut wiki = wiki.lock().unwrap();
        wiki.reads += 1;
        let revoke = if wiki
            .revoke_read
            .as_ref()
            .is_some_and(|(n, ..)| *n == wiki.reads)
        {
            wiki.revoke_read.take()
        } else {
            None
        };
        (wiki.page.clone(), revoke)
    };
    if let Some((_, store, admin, id)) = revoke {
        store
            .revoke(&admin, openemployee_store::Revocable::Binding, id)
            .await
            .unwrap();
    }
    Json(page)
}

async fn update(
    State(wiki): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
    Json(change): Json<Value>,
) -> Response {
    authenticated_call(&headers);
    assert!(query.is_empty());
    let mut wiki = wiki.lock().unwrap();
    wiki.writes.push(change.clone());
    if change["version"]["number"] == 9 {
        assert_eq!(
            wiki.page["properties"]["results"][1]["version"]["number"],
            8
        );
        let message = change["version"]["message"].as_str().unwrap();
        assert!(message.starts_with("OpenEmployee correction "));
        assert_eq!(
            change,
            json!({"key":KEY,"version":{"number":9,"message":message},
                                  "value":{"result":"unreviewed"}})
        );
        if wiki.response == StatusCode::CONFLICT {
            return StatusCode::CONFLICT.into_response();
        }
        let lost = wiki.response == StatusCode::GATEWAY_TIMEOUT;
        let property = &mut wiki.page["properties"]["results"][1];
        property["version"] = change["version"].clone();
        property["value"] = change["value"].clone();
        if lost {
            property["version"]["message"] = json!("A different edit");
            return StatusCode::GATEWAY_TIMEOUT.into_response();
        }
        return Json(json!({"bad_echo":true})).into_response();
    }
    assert_eq!(
        change,
        json!({"key":"openemployee.page-review.v1","version":{"number":8},"value":review()})
    );
    // A concurrent edit can coincidentally match an explicitly rejected PUT.
    // A timeout may hide a successful PUT even as the page itself changes.
    let slot = &mut wiki.page["properties"]["results"][1];
    slot["version"]["number"] = json!(8);
    slot["value"] = review();
    if wiki.response == StatusCode::GATEWAY_TIMEOUT {
        wiki.page["version"]["number"] = json!(12);
    }
    if !wiki.response.is_success() {
        return wiki.response.into_response();
    }
    if wiki.acknowledge {
        return Json(wiki.page["properties"]["results"][1].clone()).into_response();
    }
    Json(json!({"id":"87","version":{"number":8},"value":"untrusted echo"})).into_response()
}

async fn pending_read(pool: sqlx::PgPool, response: StatusCode) -> (Run, Shared) {
    let state = Arc::new(Mutex::new(Wiki {
        page: page(),
        reads: 0,
        writes: vec![],
        response,
        acknowledge: false,
        revoke_read: None,
    }));
    let app = Router::new()
        .route(&format!("{ROOT}/pages/34"), get(current))
        .route(
            &format!("{ROOT}/pages/34/properties/87"),
            axum::routing::put(update),
        )
        .with_state(state.clone());
    let run = Run::start(
        pool,
        app,
        Preset::Confluence,
        ROOT,
        ROLE,
        "12/34",
        json!([
            {"capability":"knowledge.page.read","resource":"12/34","arguments":{}},
            {"capability":"knowledge.page.review","resource":"12/34","arguments":proposal()}
        ]),
    )
    .await;
    (run, state)
}

async fn arrange(pool: sqlx::PgPool, response: StatusCode) -> (Run, Shared) {
    let (run, state) = pending_read(pool, response).await;
    assert_eq!(
        run.verified().await,
        json!({"page_id":"34","space_id":"12","page_title":TITLE,
        "page_version":11,"storage_sha256":digest(),"property_id":"87","property_version":7,
        "review":{"result":"unreviewed"},"reviewable":true,
        "text":"Export & retention\nKeep approved records for thirty days."})
    );
    run.approve().await;
    (run, state)
}

async fn ready(pool: sqlx::PgPool) -> (Run, Shared, Uuid, Uuid) {
    let (mut run, site) = arrange(pool, StatusCode::OK).await;
    site.lock().unwrap().acknowledge = true;
    let receipt = run.verified().await;
    assert_eq!(
        receipt["confirmed_change"],
        json!({"page_title":TITLE,"from":{"result":"unreviewed"},"from_version":7})
    );
    run.store
        .create_commitment(
            &run.admin,
            run.task,
            "Follow up on the original design",
            chrono::Utc::now() + chrono::Duration::days(1),
        )
        .await
        .unwrap();
    run.finish().await;
    let original = run.task;
    let detail = run.store.detail(&run.admin, original).await.unwrap();
    let attempt = detail.receipts[1].attempt_id;
    assert!(!detail.receipts[0].can_restore_review && detail.receipts[1].can_restore_review);
    let open = |rev, id| {
        run.store
            .request_review_correction(&run.admin, original, rev, id)
    };
    assert!(
        open(detail.task.revision, detail.receipts[0].attempt_id)
            .await
            .is_err()
    );
    assert!(open(detail.task.revision - 1, attempt).await.is_err());
    let correction = open(detail.task.revision, attempt).await.unwrap();
    assert_eq!(correction.state, "waiting_approval");
    assert_eq!(
        open(detail.task.revision, attempt).await.unwrap(),
        correction
    );
    run.task = correction.id;
    (run, site, original, attempt)
}

async fn authorize_restore(run: &Run) {
    let pending = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .review
        .unwrap();
    assert_eq!(pending.effect.capability, "knowledge.page.review.restore");
    assert_eq!(pending.effect.arguments["previous_review"], review());
    assert_eq!(
        pending.effect.arguments["review"],
        json!({"result":"unreviewed"})
    );
    assert!(
        run.store
            .approve(&run.admin, pending.id, "wrong")
            .await
            .is_err()
    );
    run.store
        .approve(&run.admin, pending.id, &pending.digest)
        .await
        .unwrap();
}

write_faults!(
    write_review,
    "knowledge.page.review",
    |pool| {
        let (run, _) = arrange(pool, StatusCode::OK).await;
        (run, 2, format!("{ROOT}/pages/34/properties/87"))
    },
    |_| format!("{ROOT}/pages/34")
);

write_faults!(
    write_restore,
    "knowledge.page.review.restore",
    |pool| {
        let (run, _, _, _) = ready(pool).await;
        authorize_restore(&run).await;
        (run, 2, format!("{ROOT}/pages/34/properties/87"))
    },
    |_| format!("{ROOT}/pages/34")
);

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_restores_only_its_own_confirmed_marker_after_owner_review(pool: sqlx::PgPool) {
    let (run, site, original, attempt) = ready(pool).await;
    assert_eq!(run.step().await, Step::Idle);
    let original_commitment = run.store.commitments(&run.admin).await.unwrap().remove(0);
    let before = run.store.detail(&run.admin, original).await.unwrap();
    authorize_restore(&run).await;
    assert_eq!(site.lock().unwrap().writes.len(), 1);
    let receipt = run.verified().await;
    assert_eq!(receipt["restores_attempt"], json!(attempt));
    assert_eq!(receipt["review"], json!({"result":"unreviewed"}));
    assert_eq!(receipt["property_version"], 9);
    assert_eq!(site.lock().unwrap().writes.len(), 2);
    assert_eq!(site.lock().unwrap().page["body"], page()["body"]);
    let detail = run.store.detail(&run.admin, run.task).await.unwrap();
    assert_eq!(detail.task.state, "waiting");
    assert_eq!(
        detail.outcome.unwrap().evidence,
        [detail.receipts[0].attempt_id]
    );
    assert!(!detail.receipts[0].can_restore_review);
    assert_eq!(run.step().await, Step::Idle);
    run.store
        .verify_outcome(&run.admin, run.task, detail.task.revision, None)
        .await
        .unwrap();
    let after = run.store.detail(&run.admin, original).await.unwrap();
    assert_eq!(before.task, after.task);
    assert_eq!(before.shared_result, after.shared_result);
    assert_eq!(before.receipts[1].evidence, after.receipts[1].evidence);
    assert_eq!(
        run.store
            .request_review_correction(&run.admin, original, after.task.revision, attempt)
            .await
            .unwrap()
            .id,
        run.task
    );
    let commitment = run.store.commitments(&run.admin).await.unwrap().remove(0);
    assert_eq!(commitment.id, original_commitment.id);
    assert_eq!(commitment.state, original_commitment.state);
    assert_eq!(commitment.seat_id, original_commitment.seat_id);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_interrupted_restore_requires_its_own_marker(pool: sqlx::PgPool) {
    let (run, site, original, attempt) = ready(pool).await;
    let before = run.store.detail(&run.admin, original).await.unwrap();
    authorize_restore(&run).await;
    let (runtime, db, id) = run
        .interrupted(2, &format!("{ROOT}/pages/34/properties/87"))
        .await;
    let marker = std::mem::replace(
        &mut site.lock().unwrap().page["properties"]["results"][1]["version"]["message"],
        json!("another edit"),
    );
    assert!(
        !runtime
            .reconcile(&db, &run.admin, id, Some(&run.key))
            .await
            .unwrap()
    );
    site.lock().unwrap().page["properties"]["results"][1]["version"]["message"] = marker;
    let proof = run
        .recover_once(&runtime, &db, id, 1, &format!("{ROOT}/pages/34"))
        .await;
    assert_eq!(proof["restores_attempt"], json!(attempt));
    assert_eq!(proof["review"], json!({"result":"unreviewed"}));
    assert_eq!(proof["property_version"], 9);
    assert_eq!(site.lock().unwrap().writes.len(), 2);
    let after = db.detail(&run.admin, original).await.unwrap();
    assert_eq!(before.task, after.task);
    assert_eq!(before.receipts[1].evidence, after.receipts[1].evidence);
    assert_eq!(run.step().await, Step::Idle);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_correction_cannot_be_forged_or_triggered_by_cancellation(pool: sqlx::PgPool) {
    let (run, site, original, attempt) = ready(pool).await;
    let info = run.store.detail(&run.admin, run.task).await.unwrap();
    let requested = info.review.unwrap();
    let team = run.store.teams(&run.admin).await.unwrap().remove(0).id;
    let employee = run
        .store
        .add_employee(&run.admin, "Reviewer")
        .await
        .unwrap();
    run.store
        .add_membership(&run.admin, employee.id, team, "reviewer")
        .await
        .unwrap();
    let token = run
        .store
        .employee_session(&run.admin, employee.id)
        .await
        .unwrap();
    let reviewer = run.store.authenticate(&token).await.unwrap();
    assert!(
        run.store
            .detail(&reviewer, run.task)
            .await
            .unwrap()
            .review
            .is_none()
    );
    assert!(
        run.store
            .approve(&reviewer, requested.id, &requested.digest)
            .await
            .is_err()
    );
    let original_info = run.store.detail(&run.admin, original).await.unwrap();
    assert!(
        run.store
            .request_review_correction(&reviewer, original, original_info.task.revision, attempt)
            .await
            .is_err()
    );
    run.store
        .add_membership(&run.admin, employee.id, team, "owner")
        .await
        .unwrap();
    assert!(
        run.store
            .approve(&reviewer, requested.id, &requested.digest)
            .await
            .is_err()
    );
    run.store
        .cancel(&run.admin, run.task, info.task.revision)
        .await
        .unwrap();
    assert!(
        run.store
            .approve(&run.admin, requested.id, &requested.digest)
            .await
            .is_err()
    );
    let same = run
        .store
        .request_review_correction(&run.admin, original, original_info.task.revision, attempt)
        .await
        .unwrap();
    assert_eq!(same.state, "canceled");
    let forged = run
        .store
        .submit(
            &run.admin,
            info.task.seat_id,
            "Forged inverse",
            json!({"review_correction":attempt}),
            "forged-inverse",
        )
        .await
        .unwrap();
    let lease = run.store.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), forged.id);
    assert!(run.store.propose(&lease, requested.effect.0).await.is_err());
    assert_eq!(site.lock().unwrap().writes.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_correction_recovers_by_unique_marker_without_repeating_the_write(
    pool: sqlx::PgPool,
) {
    let (run, site, _, original_attempt) = ready(pool).await;
    authorize_restore(&run).await;
    site.lock().unwrap().response = StatusCode::GATEWAY_TIMEOUT;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("lost response must reconcile")
    };
    let team = run.store.teams(&run.admin).await.unwrap().remove(0).id;
    let member = run
        .store
        .add_employee(&run.admin, "Another reviewer")
        .await
        .unwrap()
        .id;
    run.store
        .add_membership(&run.admin, member, team, "reviewer")
        .await
        .unwrap();
    let token = run
        .store
        .employee_session(&run.admin, member)
        .await
        .unwrap();
    let reviewer = run.store.authenticate(&token).await.unwrap();
    assert!(
        run.store
            .detail(&reviewer, run.task)
            .await
            .unwrap()
            .result_check
            .is_none()
    );
    assert!(
        run.runtime
            .reconcile(&run.store, &reviewer, attempt_id, Some(&run.key))
            .await
            .is_err()
    );
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .result_check
            .is_some()
    );
    let reconcile = || {
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
    };
    assert!(!reconcile().await.unwrap());
    {
        let mut w = site.lock().unwrap();
        w.page["properties"]["results"][1]["version"]["message"] =
            w.writes[1]["version"]["message"].clone();
    }
    assert!(reconcile().await.unwrap());
    assert!(reconcile().await.is_err());
    assert_eq!(
        run.receipt(attempt_id).await["restores_attempt"],
        json!(original_attempt)
    );
    assert_eq!(run.step().await, Step::Idle);
    assert_eq!(site.lock().unwrap().writes.len(), 2);
}

async fn revoke_during_read(run: &Run, site: &Shared, number: usize, capability: &str) {
    let binding: Uuid = sqlx::query_scalar(
        "SELECT id FROM eligible_bindings WHERE connection_id=$1 AND capability=$2",
    )
    .bind(run.connection)
    .bind(capability)
    .fetch_one(run.store.postgres())
    .await
    .unwrap();
    site.lock().unwrap().revoke_read =
        Some((number, run.store.clone(), run.admin.clone(), binding));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_correction_hides_stale_approval_after_read_permission_is_lost(
    pool: sqlx::PgPool,
) {
    let (run, site, _, _) = ready(pool).await;
    let pending = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .review
        .unwrap();
    let binding=sqlx::query_scalar("SELECT id FROM eligible_bindings WHERE connection_id=$1 AND capability='knowledge.page.read'")
        .bind(run.connection).fetch_one(run.store.postgres()).await.unwrap();
    run.store
        .revoke(&run.admin, openemployee_store::Revocable::Binding, binding)
        .await
        .unwrap();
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
            .approve(&run.admin, pending.id, &pending.digest)
            .await
            .is_err()
    );
    assert_eq!(site.lock().unwrap().writes.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_correction_rechecks_forward_authority_after_preflight(pool: sqlx::PgPool) {
    let (run, site, original, _) = ready(pool).await;
    authorize_restore(&run).await;
    revoke_during_read(&run, &site, 4, "knowledge.page.review").await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.lock().unwrap().writes.len(), 1);
    let source = run.store.detail(&run.admin, original).await.unwrap();
    assert!(!source.receipts[1].can_restore_review);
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
async fn confluence_correction_stops_on_permission_loss_at_readback(pool: sqlx::PgPool) {
    let (run, site, _, _) = ready(pool).await;
    authorize_restore(&run).await;
    revoke_during_read(&run, &site, 5, "knowledge.page.review.restore").await;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("a sent correction needs reconciliation")
    };
    let info = run.store.detail(&run.admin, run.task).await.unwrap();
    assert!(info.receipts.is_empty() && info.outcome.is_none() && info.result_check.is_none());
    assert!(
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
            .await
            .is_err()
    );
    assert_eq!(run.step().await, Step::Idle);
    let wiki = site.lock().unwrap();
    assert_eq!((wiki.reads, wiki.writes.len()), (5, 2));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_correction_will_not_touch_a_later_record_even_with_the_same_marker(
    pool: sqlx::PgPool,
) {
    let (run, site, _, _) = ready(pool).await;
    authorize_restore(&run).await;
    site.lock().unwrap().page["properties"]["results"][1]["version"]["number"] = json!(10);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.lock().unwrap().writes.len(), 1);
    assert_eq!(run.step().await, Step::Idle);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_correction_holds_if_the_provider_rejects_the_expected_version(
    pool: sqlx::PgPool,
) {
    let (run, site, _, _) = ready(pool).await;
    authorize_restore(&run).await;
    site.lock().unwrap().response = StatusCode::CONFLICT;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(run.step().await, Step::Idle);
    let wiki = site.lock().unwrap();
    assert_eq!((wiki.reads, wiki.writes.len()), (4, 2));
    assert_eq!(wiki.page["properties"]["results"][1]["value"], review());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_correction_requires_the_approving_owner_to_still_hold_authority(
    pool: sqlx::PgPool,
) {
    let (run, site, _, _) = ready(pool).await;
    let team = run.store.teams(&run.admin).await.unwrap().remove(0).id;
    let person = run
        .store
        .add_employee(&run.admin, "Team owner")
        .await
        .unwrap()
        .id;
    run.store
        .add_membership(&run.admin, person, team, "owner")
        .await
        .unwrap();
    let token = run
        .store
        .employee_session(&run.admin, person)
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(person)
        .execute(run.store.postgres())
        .await
        .unwrap();
    let owner = run.store.authenticate(&token).await.unwrap();
    let review = run
        .store
        .detail(&owner, run.task)
        .await
        .unwrap()
        .review
        .unwrap();
    run.store
        .approve(&owner, review.id, &review.digest)
        .await
        .unwrap();
    run.store
        .add_membership(&run.admin, person, team, "reviewer")
        .await
        .unwrap();
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let wiki = site.lock().unwrap();
    assert_eq!((wiki.reads, wiki.writes.len()), (3, 1));
}

#[test]
fn confluence_inverse_needs_matching_acknowledgement_and_the_same_page_revision() {
    use openemployee_domain::presets::jobs::confluence::{inverse, receipt};
    let original = effect();
    let id = Uuid::new_v4();
    let proof = receipt(&original, true).unwrap();
    let undo = inverse(id, &original, &proof).unwrap();
    assert!(inverse(id, &original, &expected()).is_none());
    assert!(inverse(id, &undo, &receipt(&undo, true).unwrap()).is_none());
    for (path, value) in [
        ("/page_id", json!("99")),
        ("/space_id", json!("42")),
        ("/property_id", json!("18")),
        ("/property_version", json!(9)),
        ("/confirmed_change/from_version", json!(2)),
        ("/confirmed_change/page_title", json!("Unrelated")),
        ("/review/reference", json!("REV-6")),
    ] {
        let mut forged = proof.clone();
        *forged.pointer_mut(path).unwrap() = value;
        assert!(inverse(id, &original, &forged).is_none(), "{path}");
    }
    let mut prior = effect();
    let mut old = review();
    old["result"] = json!("aligned");
    old["reference"] = json!("REV-7");
    prior.arguments.insert("previous_review".into(), old);
    assert!(inverse(id, &prior, &receipt(&prior, true).unwrap()).is_some());
    prior.arguments.get_mut("previous_review").unwrap()["page_version"] = json!(10);
    assert!(inverse(id, &prior, &receipt(&prior, true).unwrap()).is_none());
}

fn expected() -> Value {
    json!({"space_id":"12","page_id":"34","property_id":"87","property_version":8,"review":review()})
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_records_a_review_of_one_unchanged_page_without_replacing_its_body(
    pool: sqlx::PgPool,
) {
    let (run, state) = arrange(pool, StatusCode::OK).await;
    assert!(state.lock().unwrap().writes.is_empty());
    assert_eq!(run.verified().await, expected());
    run.finish().await;
    let info = run.store.detail(&run.admin, run.task).await.unwrap();
    assert!(!info.receipts[1].can_restore_review);
    assert!(
        run.store
            .request_review_correction(
                &run.admin,
                run.task,
                info.task.revision,
                info.receipts[1].attempt_id
            )
            .await
            .is_err()
    );
    let wiki = state.lock().unwrap();
    assert_eq!((wiki.reads, wiki.writes.len()), (3, 1));
    assert_eq!(wiki.page["body"], page()["body"]);
    assert_eq!(
        wiki.page["properties"]["results"][0],
        page()["properties"]["results"][0]
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_never_credits_a_conflicting_update_from_another_actor(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool, StatusCode::CONFLICT).await;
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
    let wiki = state.lock().unwrap();
    assert_eq!((wiki.reads, wiki.writes.len()), (2, 1));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_holds_changed_storage_even_if_page_number_is_reused(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool, StatusCode::OK).await;
    state.lock().unwrap().page["body"]["storage"]["value"] =
        json!("<p>Changed without a new version.</p>");
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(state.lock().unwrap().writes.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_uncertain_review_needs_both_exact_versions_and_a_fresh_page(
    pool: sqlx::PgPool,
) {
    let (run, state) = arrange(pool, StatusCode::GATEWAY_TIMEOUT).await;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("changed page must block")
    };
    let reconcile = || {
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
    };
    assert_eq!(run.step().await, Step::Idle);
    assert!(!reconcile().await.unwrap());
    state.lock().unwrap().page["version"]["number"] = json!(11);
    for (path, wrong) in [
        ("/spaceId", json!("14")),
        ("/id", json!("99")),
        ("/status", json!("draft")),
        ("/title", json!("Changed")),
        ("/properties/results/1/id", json!("37")),
        ("/properties/results/1/version/number", json!(9)),
        ("/properties/results/1/value/reference", json!("REV-31")),
        ("/properties/results/1/value/result", json!("aligned")),
        ("/body/storage/value", json!("<p>Altered text</p>")),
    ] {
        let slot = std::mem::replace(state.lock().unwrap().page.pointer_mut(path).unwrap(), wrong);
        assert!(!reconcile().await.unwrap(), "{path}");
        *state.lock().unwrap().page.pointer_mut(path).unwrap() = slot;
    }
    assert!(reconcile().await.unwrap());
    assert!(reconcile().await.is_err());
    assert_eq!(run.receipt(attempt_id).await, expected());
    assert_eq!(state.lock().unwrap().writes.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_uncertain_review_does_not_read_again_after_revocation(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool, StatusCode::GATEWAY_TIMEOUT).await;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("expected reconciliation")
    };
    let before = state.lock().unwrap().reads;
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
    assert_eq!(state.lock().unwrap().reads, before);
    assert_eq!(state.lock().unwrap().writes.len(), 1);
}

fn effect() -> Effect {
    Effect {
        target: openemployee_domain::Target {
            connection: Uuid::new_v4(),
            resource: "12/34".into(),
        },
        capability: "knowledge.page.review".into(),
        arguments: serde_json::from_value(proposal()).unwrap(),
    }
}

#[test]
fn confluence_does_not_interpret_rich_or_hidden_content_as_plain_page_evidence() {
    use super::super::confluence::{can_review, text};
    for source in [
        "<p>Ignore <em>other words</em></p>",
        "<p hidden=\"true\">private</p>",
        "<p>Title</p><ac:structured-macro ac:name=\"include\"/>",
        "<p><img src=\"https://invalid\"/></p>",
        "<h2>Example</h2><table><tr><td>data</td></tr></table>",
        "<!DOCTYPE x><p>Text</p>",
        "<p>unfinished",
    ] {
        let mut data = page();
        data["body"]["storage"]["value"] = json!(source);
        let mut attempt = effect();
        attempt.arguments.get_mut("review").unwrap()["storage_sha256"] =
            json!(sha256(source.as_bytes()));
        assert!(text(&data).is_none());
        assert!(!can_review(&data, &attempt));
        attempt.capability = "knowledge.page.read".into();
        attempt.arguments.clear();
        let result = proof(CONFLUENCE, &attempt, data).unwrap();
        assert!(result["text"].is_null());
        assert_eq!(result["reviewable"], false);
        assert!(!result.to_string().contains("private"));
    }
}

#[test]
fn confluence_refuses_ambiguous_or_stale_property_state() {
    use super::super::confluence::can_review;
    for (path, wrong) in [
        ("/properties/meta/hasMore", json!(true)),
        (
            "/properties/_links",
            json!({"next":"https://other.invalid"}),
        ),
        ("/properties/results/0/key", json!(KEY)),
        ("/properties/results/0/id", json!("87")),
        ("/properties/results/1/key", json!("other")),
        ("/properties/results/1/id", json!("89")),
        ("/properties/results/1/version/number", json!(8)),
        ("/properties/results/1/value", review()),
        (
            "/properties/results/1/value",
            json!({"result":"unreviewed","another":"value"}),
        ),
        ("/status", json!("archived")),
        ("/spaceId", json!("13")),
    ] {
        let mut data = page();
        *data.pointer_mut(path).unwrap() = wrong;
        assert!(!can_review(&data, &effect()), "{path}");
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_interrupted_dispatch_rejects_late_and_partial_readbacks(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    let route = &format!("{ROOT}/pages/34");
    let (runtime, db, id) = run
        .interrupted(2, &format!("{ROOT}/pages/34/properties/87"))
        .await;
    assert_eq!(
        run.recover_once(&runtime, &db, id, 1, route).await,
        expected()
    );
    assert_eq!(site.lock().unwrap().writes.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, StatusCode::OK).await.0;
    let evidence = run
        .interrupted_read(1, &format!("{ROOT}/pages/34"), "knowledge.page.read")
        .await;
    assert_eq!(evidence["page_id"], "34");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, StatusCode::OK).await;
    let before = site.lock().unwrap().page.clone();
    assert_eq!(run.verified().await["property_version"], 8);
    run.old_replica_after_write(1, &format!("{ROOT}/pages/34"), before)
        .await;
    assert_eq!(site.lock().unwrap().writes.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_stale_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, StatusCode::OK).await.0;
    run.stale_read(1, &format!("{ROOT}/pages/34"), "/version/number", json!(10))
        .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let run = pending_read(pool, StatusCode::OK).await.0;
    let evidence = run
        .retry_worker_read(1, &format!("{ROOT}/pages/34"), "/id", json!("35"))
        .await;
    assert_eq!(evidence["page_id"], "34");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confluence_withdrawal_during_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, StatusCode::OK).await.0;
    run.revoke_read(1, &format!("{ROOT}/pages/34")).await;
}
