use super::*;
use axum::{
    extract::{OriginalUri, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};

const TARGET: &str = "31/317";
const PATH: &str = "/api/v2/tickets/317";
const MESSAGE: &str = "Thank you for the update.";

pub(super) fn workflow() -> Value {
    json!({"agent_id":481,"requester_id":291,"public_audience_verified":true})
}

struct Desk {
    data: Value,
    writes: Vec<Uuid>,
    code: StatusCode,
}
type Shared = Arc<Mutex<Desk>>;

async fn get_record(
    State(desk): State<Shared>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Json<Value> {
    authenticated_call(&headers);
    assert_eq!(headers["cache-control"], "no-cache");
    let d = desk.lock().unwrap();
    Json(match uri.path() {
        "/api/v2/users/me" => json!({"user":d.data["agent"]}),
        "/api/v2/users/291" => json!({"user":d.data["requester"]}),
        PATH => json!({"ticket":d.data["ticket"]}),
        "/api/v2/tickets/317/audits" => {
            assert_eq!(uri.query(), Some("sort_order=desc"));
            json!({"audits":d.data["audits"]})
        }
        "/api/v2/tickets/317/comments" => {
            assert_eq!(uri.query(), Some("sort_order=desc&per_page=1"));
            json!({"comments":d.data["comments"]})
        }
        _ => panic!("unexpected Zendesk read"),
    })
}

async fn post(
    State(desk): State<Shared>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Response {
    authenticated_call(&headers);
    let attempt: Uuid =
        serde_json::from_value(payload["ticket"]["metadata"]["openemployee_attempt"].clone())
            .unwrap();
    assert_eq!(
        payload,
        json!({"ticket":{"safe_update":true,"updated_stamp":ORIGINAL,
        "comment":{"public":true,"body":MESSAGE},"metadata":{"openemployee_attempt":attempt}}})
    );
    let mut d = desk.lock().unwrap();
    d.writes.push(attempt);
    assert_eq!(d.writes.len(), 1);
    d.data["ticket"]["updated_at"] = json!(UPDATED);
    d.data["audits"] = json!([{"id":83,"author_id":481,"ticket_id":317,"created_at":UPDATED,
        "events":[{"type":"Comment","id":84,"public":true,"body":MESSAGE,"attachments":[]},
                  {"type":"Notification","subject":"Never include in a receipt"}],
        "metadata":{"custom":{"openemployee_attempt":attempt},"system":{"ip_address":"192.0.2.7"}}}]);
    d.data["comments"] = json!([{"id":84,"audit_id":83,"author_id":481,"public":true,
        "body":MESSAGE,"plain_body":MESSAGE,"created_at":UPDATED,"attachments":[]}]);
    (
        d.code,
        Json(json!({"ticket":d.data["ticket"],"audit":d.data["audits"][0]})),
    )
        .into_response()
}

async fn prepare(pool: sqlx::PgPool) -> (Run, Shared) {
    let d = Arc::new(Mutex::new(Desk {
        data: json!({
            "agent":{"id":481,"role":"agent","verified":true,"active":true,"suspended":false},
            "requester":{"id":291,"role":"end-user","verified":true,"active":true,"suspended":false,
                "organization_id":31,"email":"private@example.invalid"},
            "ticket":{"id":317,"organization_id":31,"status":"open","updated_at":ORIGINAL,
                "requester_id":291,"assignee_id":481,"sharing_agreement_ids":[],
                "collaborator_ids":[],"follower_ids":[],"email_cc_ids":[],
                "is_public":true,"via":{"channel":"email"},"subject":"Private title"}
        }),
        writes: vec![],
        code: StatusCode::OK,
    }));
    let app = Router::new()
        .route(PATH, get(get_record).put(post))
        .route("/api/v2/users/me", get(get_record))
        .route("/api/v2/users/291", get(get_record))
        .route("/api/v2/tickets/317/audits", get(get_record))
        .route("/api/v2/tickets/317/comments", get(get_record))
        .with_state(d.clone());
    let steps = json!([
        {"capability":"support.case.status","resource":TARGET,"arguments":{}},
        {"capability":"support.case.reply","resource":TARGET,"arguments":{"workflow":workflow(),"updated_stamp":ORIGINAL,"body":MESSAGE}}
    ]);
    let run = Run::start(
        pool,
        app,
        Preset::Zendesk,
        "/api/v2",
        SUPPORT,
        TARGET,
        steps,
    )
    .await;
    assert_eq!(
        run.verified().await,
        json!({"ticket":{"id":317,"organization_id":31,"updated_at":ORIGINAL,"status":"open"}})
    );
    run.approve().await;
    assert!(d.lock().unwrap().writes.is_empty());
    (run, d)
}

write_faults!(
    write_reply,
    "support.case.reply",
    |pool| { (prepare(pool).await.0, 4, PATH.into()) },
    |route| route,
    5
);

fn receipt(attempt: Uuid) -> Value {
    json!({"ticket":{"id":317,"organization_id":31,"updated_at":UPDATED},
        "agent_id":481,"requester_id":291,"public":true,"updated_stamp":ORIGINAL,
        "audit_id":83,"comment_id":84,"body_sha256":openemployee_domain::sha256(MESSAGE.as_bytes()),
        "applied_attempt":attempt})
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_replies_once_with_trusted_public_receipt(pool: sqlx::PgPool) {
    let (run, d) = prepare(pool).await;
    let step = run.step().await;
    let Step::Verified { attempt_id, .. } = step else {
        panic!("reply not verified: {step:?}")
    };
    assert_eq!(d.lock().unwrap().writes, [attempt_id]);
    let detail = run.store.detail(&run.admin, run.task).await.unwrap();
    assert_eq!(detail.receipts.len(), 2);
    assert!(!detail.receipts[0].zendesk_reply);
    assert!(detail.receipts[1].zendesk_reply);
    assert_eq!(detail.receipts[1].evidence, receipt(attempt_id));
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_changed_public_audience_stops_before_post(pool: sqlx::PgPool) {
    let (run, d) = prepare(pool).await;
    d.lock().unwrap().data["ticket"]["email_cc_ids"] = json!([93]);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(d.lock().unwrap().writes.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_status_rejects_old_replica_after_reply(pool: sqlx::PgPool) {
    let (run, d) = prepare(pool).await;
    let prior = d.lock().unwrap().data["ticket"].clone();
    assert_eq!(run.verified().await["ticket"]["updated_at"], UPDATED);
    // A stale endpoint can consistently serve the same old ticket on both
    // reads. The later, verified reply is an independent lower bound.
    d.lock().unwrap().data["ticket"] = prior;
    let lease = run.store.claim_live().await.unwrap().unwrap();
    let read = Effect {
        capability: ZENDESK_STATUS.into(),
        target: openemployee_domain::Target {
            connection: run.connection,
            resource: TARGET.into(),
        },
        arguments: Default::default(),
    };
    let id = run.store.propose(&lease, read).await.unwrap();
    let step = run
        .runtime
        .dispatch_proposal(&run.store, &lease, Some(&run.key), id)
        .await
        .unwrap();
    assert_eq!(step, Step::Held { task_id: run.task });
    let held = run.store.detail(&run.admin, run.task).await.unwrap();
    assert_eq!(
        held.wait,
        Some(openemployee_store::TaskWait::ConflictingRead)
    );
    assert_eq!(held.receipts.len(), 2);
    assert_eq!(d.lock().unwrap().writes.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_reply_requires_its_current_reader_even_after_approval(pool: sqlx::PgPool) {
    let (run, d) = prepare(pool).await;
    sqlx::query(
        "UPDATE eligible_bindings SET enabled=false WHERE capability='support.case.status'",
    )
    .execute(run.store.postgres())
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
    let outcome = run.runtime.step(&run.store, Some(&run.key)).await;
    assert!(!matches!(outcome, Ok(Step::Verified { .. })));
    assert!(d.lock().unwrap().writes.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_interrupted_reply_never_reposts(pool: sqlx::PgPool) {
    let (run, d) = prepare(pool).await;
    let (runtime, db, id) = run.interrupted(4, PATH).await;
    assert_eq!(
        run.recover_once(&runtime, &db, id, 5, PATH).await,
        receipt(id)
    );
    assert_eq!(d.lock().unwrap().writes, [id]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_reply_checks_the_audit_author_customer_and_original_body(pool: sqlx::PgPool) {
    let (run, d) = prepare(pool).await;
    d.lock().unwrap().code = StatusCode::GATEWAY_TIMEOUT;
    let Step::Reconciliation { attempt_id: id, .. } = run.step().await else {
        panic!("missing reconciliation")
    };
    let check = || {
        run.runtime
            .reconcile(&run.store, &run.admin, id, Some(&run.key))
    };
    for (field, substitute) in [
        ("/agent/id", json!(482)),
        ("/requester/organization_id", json!(99)),
        ("/ticket/requester_id", json!(478)),
        ("/ticket/follower_ids", json!([462])),
        ("/ticket/updated_at", json!(ORIGINAL)),
        ("/ticket/assignee_id", json!(112)),
        ("/audits/0/author_id", json!(234)),
        ("/audits/0/ticket_id", json!(234)),
        (
            "/audits/0/metadata/custom/openemployee_attempt",
            json!(Uuid::new_v4()),
        ),
        ("/audits/0/events/0/body", json!("Other response")),
        ("/comments/0/audit_id", json!(681)),
        ("/comments/0/public", json!(false)),
        ("/comments/0/plain_body", json!("Edited comment")),
        ("/comments/0/attachments", json!([{}])),
    ] {
        let old = std::mem::replace(
            d.lock().unwrap().data.pointer_mut(field).unwrap(),
            substitute,
        );
        assert!(!check().await.unwrap(), "{field}");
        *d.lock().unwrap().data.pointer_mut(field).unwrap() = old;
    }
    assert!(check().await.unwrap());
    assert!(check().await.is_err());
    assert_eq!(run.receipt(id).await, receipt(id));
    assert_eq!(d.lock().unwrap().writes, [id]);
}
