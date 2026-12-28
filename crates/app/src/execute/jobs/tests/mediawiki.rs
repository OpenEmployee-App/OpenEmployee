use super::*;
use axum::{
    extract::{OriginalUri, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use openemployee_domain::sha256;
use std::collections::BTreeMap;

const ROLE: &str = include_str!("../../../../../../fixtures/roles/it-architect.json");
const ROUTE: &str = "/w/api.php";
const TARGET: &str = "0/34";
const TITLE: &str = "Service handbook";
const BEFORE: &str = "Owner: Case team.\nNotify within 48 hours.\nUse the case number.";
const AFTER: &str = "Owner: Case team.\nNotify within 24 hours.\nUse the case number.";
const CSRF: &str = "0123456789abcdef0123456789abcdef+\\";

pub(super) fn workflow() -> Value {
    json!({"wiki_id":"companywiki","actor_id":91,"actor_name":"Handbook editor",
        "conditional_updates_verified":true})
}

fn proposal() -> Value {
    json!({"workflow":workflow(),"page_title":TITLE,"revision":108,
        "original":BEFORE,"before":"48 hours","after":"24 hours"})
}

fn current() -> Value {
    json!({"batchcomplete":true,"query":{
    "general":{"wikiid":"companywiki","sitename":"Internal documentation"},
    "userinfo":{"id":91,"name":"Handbook editor"},
    "pages":[{"pageid":34,"title":TITLE,"ns":0,"contentmodel":"text","lastrevid":108,
        "revisions":[{"revid":108,"parentid":101,"user":"Colleague","userid":92,
            "comment":"Other private information",
            "slots":{"main":{"contentmodel":"text","contentformat":"text/plain","content":BEFORE}}
        }]}]}})
}

struct Site {
    body: Value,
    csrf: &'static str,
    attempts: Vec<Uuid>,
    preflights: usize,
    reads: usize,
    status: StatusCode,
    override_reply: Option<Value>,
}
type Shared = Arc<Mutex<Site>>;

async fn observe(
    State(site): State<Shared>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Json<Value> {
    authenticated_call(&headers);
    let args: BTreeMap<_, _> = url::form_urlencoded::parse(uri.query().unwrap().as_bytes())
        .into_owned()
        .collect();
    assert_eq!(args["action"], "query");
    assert_eq!(args["assert"], "user");
    assert_eq!(args["assertuser"], "Handbook editor");
    assert_eq!(args["pageids"], "34");
    assert_eq!(args["rvslots"], "*");
    assert_eq!(
        args["rvprop"],
        "ids|user|userid|comment|content|contentmodel"
    );
    assert_eq!(args["prop"], "info|revisions");
    assert_eq!(args["formatversion"], "2");
    let mut s = site.lock().unwrap();
    let mut body = s.body.clone();
    if args.get("type").is_some_and(|kind| kind == "csrf") {
        assert_eq!(args["meta"], "siteinfo|userinfo|tokens");
        assert_eq!(args.len(), 12);
        s.preflights += 1;
        body["query"]["tokens"] = json!({"csrftoken":s.csrf});
    } else {
        assert_eq!(args["meta"], "siteinfo|userinfo");
        assert_eq!(args.len(), 11);
        s.reads += 1;
    }
    Json(body)
}

async fn edit(
    State(site): State<Shared>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: String,
) -> Response {
    authenticated_call(&headers);
    assert_eq!(headers["content-type"], "application/x-www-form-urlencoded");
    assert!(uri.query().is_none());
    let pairs: Vec<_> = url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    assert_eq!(pairs.len(), 14);
    assert_eq!(pairs.last().unwrap().0, "token");
    let args: BTreeMap<_, _> = pairs.into_iter().collect();
    let id: Uuid = args["summary"]
        .strip_prefix("OpenEmployee amendment ")
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        json!(args),
        json!({"action":"edit","format":"json","formatversion":"2",
        "pageid":"34","baserevid":"108","nocreate":"1","assert":"user","assertuser":"Handbook editor",
        "watchlist":"nochange","contentmodel":"text","contentformat":"text/plain","text":AFTER,
        "summary":format!("OpenEmployee amendment {id}"),"token":CSRF})
    );
    let mut s = site.lock().unwrap();
    s.attempts.push(id);
    if let Some(reply) = s.override_reply.clone() {
        return Json(reply).into_response();
    }
    let page = &mut s.body["query"]["pages"][0];
    assert_eq!(page["lastrevid"], 108);
    page["lastrevid"] = json!(115);
    let rev = &mut page["revisions"][0];
    rev["revid"] = json!(115);
    rev["parentid"] = json!(108);
    rev["user"] = json!("Handbook editor");
    rev["userid"] = json!(91);
    rev["comment"] = json!(args["summary"]);
    rev["slots"]["main"]["content"] = json!(AFTER);
    (
        s.status,
        Json(
            json!({"edit":{"result":"Success","pageid":34,"title":TITLE,"oldrevid":108,
        "newrevid":115,"newtimestamp":"2026-11-30T01:02:23Z"}}),
        ),
    )
        .into_response()
}

async fn pending_read(pool: sqlx::PgPool) -> (Run, Shared) {
    let site = Arc::new(Mutex::new(Site {
        body: current(),
        csrf: CSRF,
        attempts: vec![],
        preflights: 0,
        reads: 0,
        status: StatusCode::OK,
        override_reply: None,
    }));
    let app = Router::new()
        .route(ROUTE, get(observe).post(edit))
        .with_state(site.clone());
    let run = Run::start(pool,app,Preset::Mediawiki,"/w",ROLE,TARGET,json!([
        {"capability":"knowledge.wiki.read","resource":TARGET,"arguments":{"workflow":workflow()}},
        {"capability":"knowledge.wiki.amend","resource":TARGET,"arguments":proposal()}
    ])).await;
    (run, site)
}

async fn arrange(pool: sqlx::PgPool) -> (Run, Shared) {
    let (run, site) = pending_read(pool).await;
    assert_eq!(
        run.verified().await,
        json!({"page_id":34,"wiki_id":"companywiki","page_title":TITLE,
        "revision":108,"original":BEFORE,"sha256":sha256(BEFORE.as_bytes())})
    );
    run.approve().await;
    assert_eq!(site.lock().unwrap().preflights, 0);
    (run, site)
}

fn receipt(id: Uuid) -> Value {
    json!({"wiki_id":"companywiki","page_id":34,"page_title":TITLE,"revision":115,"parent_id":108,
        "sha256":sha256(AFTER.as_bytes()),"actor_name":"Handbook editor","actor_id":91,"applied_attempt":id})
}

write_faults!(write_amend, "knowledge.wiki.amend", |pool| {
    (arrange(pool).await.0, 2, ROUTE.into())
});

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_amends_one_reviewed_text_passage_and_proves_the_child_revision(
    pool: sqlx::PgPool,
) {
    let (run, site) = arrange(pool).await;
    let Step::Verified { attempt_id, .. } = run.step().await else {
        panic!("amendment not verified")
    };
    assert_eq!(run.receipt(attempt_id).await, receipt(attempt_id));
    run.finish().await;
    let s = site.lock().unwrap();
    assert_eq!(s.attempts, [attempt_id]);
    assert_eq!((s.preflights, s.reads), (1, 2));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let (run, _) = pending_read(pool).await;
    let read = run
        .retry_worker_read(1, ROUTE, "/query/pages/0/pageid", json!(35))
        .await;
    assert_eq!(read["original"], BEFORE);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_stale_worker_read(pool: sqlx::PgPool) {
    let (run, _) = pending_read(pool).await;
    // Even when a cache keeps the same revision ID it cannot substitute bytes.
    run.stale_read(
        1,
        ROUTE,
        "/query/pages/0/revisions/0/slots/main/content",
        json!("Older handbook"),
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_withdrawal_during_worker_read(pool: sqlx::PgPool) {
    pending_read(pool).await.0.revoke_read(1, ROUTE).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_interrupted_worker_read(pool: sqlx::PgPool) {
    let (run, _) = pending_read(pool).await;
    let read = run.interrupted_read(1, ROUTE, "knowledge.wiki.read").await;
    assert_eq!(read["page_id"], 34);
}

async fn withdraw_reader(run: &Run) {
    let binding:Uuid=sqlx::query_scalar("SELECT id FROM eligible_bindings WHERE connection_id=$1 AND capability='knowledge.wiki.read'")
        .bind(run.connection).fetch_one(run.store.postgres()).await.unwrap();
    run.store
        .revoke(&run.admin, openemployee_store::Revocable::Binding, binding)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_withdrawn_reader_also_hides_the_previous_edit_from_planning(pool: sqlx::PgPool) {
    let (run, _) = arrange(pool).await;
    run.verified().await;
    withdraw_reader(&run).await;
    let lease = run.store.claim_live().await.unwrap().unwrap();
    let plan = run.store.plan_live(&lease).await.unwrap();
    assert!(plan.observations.is_empty());
    assert!(plan.tools.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_rechecks_read_scope_after_approval(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    withdraw_reader(&run).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let s = site.lock().unwrap();
    assert_eq!((s.reads, s.preflights), (1, 0));
    assert!(s.attempts.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_recovery_cannot_use_the_edit_grant_as_a_reader(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    site.lock().unwrap().status = StatusCode::GATEWAY_TIMEOUT;
    let Step::Reconciliation { attempt_id: id, .. } = run.step().await else {
        panic!("lost reply")
    };
    withdraw_reader(&run).await;
    assert!(
        run.runtime
            .reconcile(&run.store, &run.admin, id, Some(&run.key))
            .await
            .is_err()
    );
    let s = site.lock().unwrap();
    assert_eq!((s.reads, s.preflights), (1, 1));
    assert_eq!(s.attempts, [id]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, _) = arrange(pool).await;
    assert_eq!(run.verified().await["revision"], 115);
    run.old_replica_after_write(1, ROUTE, current()).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_holds_a_changed_revision_before_dispatch(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    {
        let mut s = site.lock().unwrap();
        let page = &mut s.body["query"]["pages"][0];
        page["lastrevid"] = json!(110);
        page["revisions"][0]["revid"] = json!(110);
    }
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let s = site.lock().unwrap();
    assert_eq!(s.preflights, 1);
    assert!(s.attempts.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_refuses_ambiguous_anonymous_csrf(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    site.lock().unwrap().csrf = "+\\";
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(site.lock().unwrap().attempts.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_revocation_during_preflight_stops_the_edit(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    run.revoke_preflight(ROUTE).await;
    assert!(site.lock().unwrap().attempts.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_partial_preflight_stops_the_edit(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    run.refuse_partial(1, ROUTE).await;
    assert!(site.lock().unwrap().attempts.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_edit_conflict_cannot_be_rescued_by_a_matching_page(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    site.lock().unwrap().override_reply = Some(json!({"error":{"code":"editconflict"}}));
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(run.step().await, Step::Idle);
    let s = site.lock().unwrap();
    assert_eq!(s.attempts.len(), 1);
    assert_eq!(s.reads, 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_interrupted_dispatch_rejects_late_and_partial_readbacks(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    let (runtime, db, id) = run.interrupted(2, ROUTE).await;
    assert_eq!(
        run.recover_once(&runtime, &db, id, 1, ROUTE).await,
        receipt(id)
    );
    let s = site.lock().unwrap();
    assert_eq!(s.attempts, [id]);
    assert_eq!(s.preflights, 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_reconciles_only_the_matching_editor_revision_and_marker(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    site.lock().unwrap().status = StatusCode::GATEWAY_TIMEOUT;
    let Step::Reconciliation { attempt_id: id, .. } = run.step().await else {
        panic!("lost reply")
    };
    let reconcile = || {
        run.runtime
            .reconcile(&run.store, &run.admin, id, Some(&run.key))
    };
    assert_eq!(run.step().await, Step::Idle);
    for (path, value) in [
        ("/query/userinfo/name", json!("Other editor")),
        ("/query/userinfo/id", json!(92)),
        ("/query/general/wikiid", json!("otherwiki")),
        ("/query/pages/0/pageid", json!(35)),
        ("/query/pages/0/title", json!("Another handbook")),
        ("/query/pages/0/ns", json!(1)),
        ("/query/pages/0/revisions/0/parentid", json!(109)),
        ("/query/pages/0/revisions/0/userid", json!(92)),
        ("/query/pages/0/revisions/0/user", json!("Other editor")),
        (
            "/query/pages/0/revisions/0/comment",
            json!(format!("OpenEmployee amendment {}", Uuid::new_v4())),
        ),
        (
            "/query/pages/0/revisions/0/slots/main/content",
            json!(format!("{AFTER} Extra.")),
        ),
        (
            "/query/pages/0/revisions/0/slots/main/contentmodel",
            json!("wikitext"),
        ),
    ] {
        let old = std::mem::replace(site.lock().unwrap().body.pointer_mut(path).unwrap(), value);
        assert!(!reconcile().await.unwrap(), "{path}");
        *site.lock().unwrap().body.pointer_mut(path).unwrap() = old;
    }
    assert!(reconcile().await.unwrap());
    assert!(reconcile().await.is_err());
    assert_eq!(run.receipt(id).await, receipt(id));
    run.finish().await;
    let s = site.lock().unwrap();
    assert_eq!(s.attempts, [id]);
    assert_eq!(s.preflights, 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_cannot_submit_a_fabricated_document_for_review(pool: sqlx::PgPool) {
    let (run, site) = pending_read(pool).await;
    run.verified().await;
    let lease = run.store.claim_live().await.unwrap().unwrap();
    let mut args = proposal();
    args["original"] = json!("48 hours");
    let effect = serde_json::from_value(json!({"capability":"knowledge.wiki.amend",
        "target":{"resource":TARGET,"connection":run.connection},"arguments":args}))
    .unwrap();
    assert!(run.store.propose(&lease, effect).await.is_err());
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .review
            .is_none()
    );
    let s = site.lock().unwrap();
    assert_eq!((s.reads, s.preflights), (1, 0));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mediawiki_rejects_unbounded_and_hidden_pages(pool: sqlx::PgPool) {
    let (run, _) = pending_read(pool).await;
    let mut records = Vec::new();
    for (path, key, value) in [
        ("", "continue", json!({"rvcontinue":"more"})),
        ("", "warnings", json!({"query":"unsupported option"})),
        ("/query", "tokens", json!({"csrftoken":CSRF})),
        ("/query/userinfo", "anon", json!(true)),
        ("/query/pages/0", "lastrevid", json!(109)),
        ("/query/pages/0", "contentmodel", json!("wikitext")),
        ("/query/pages/0", "redirect", json!(true)),
        ("/query/pages/0/revisions/0", "texthidden", json!(true)),
        (
            "/query/pages/0/revisions/0/slots",
            "other",
            json!({"content":"Other"}),
        ),
        (
            "/query/pages/0/revisions/0/slots/main",
            "content",
            json!(TOKEN),
        ),
        (
            "/query/pages/0/revisions/0/slots/main",
            "content",
            json!("x".repeat(4097)),
        ),
    ] {
        let mut body = current();
        body.pointer_mut(path).unwrap()[key] = value;
        records.push(body.to_string());
    }
    assert_eq!(run.read_failures(ROUTE, records).await["revision"], 108);
}
