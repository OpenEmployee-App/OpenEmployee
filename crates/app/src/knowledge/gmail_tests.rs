use super::*;
use hmac::{Hmac, KeyInit, Mac};
use openemployee_store::{
    Human, Keyring, NewSource, SelectSource, SyncStatus,
    knowledge_notifications::{Registration, SignedNotice},
};
use sha2::Sha256;
use std::sync::{Arc, Mutex};

const LABEL: &str = "Label_1";
const PROVIDER: &str = "google.gmail";
const NOTICE_KEY: &str = "fixture-only-gmail-label-refresh-secret";

#[derive(Default)]
struct Mailbox {
    current: Vec<u64>,
    omit: Option<u64>,
    trouble: &'static str,
    lists: Vec<usize>,
    full: Vec<u64>,
    checked: Vec<u64>,
}

type Shared = Arc<Mutex<Mailbox>>;
type Params = Query<std::collections::HashMap<String, String>>;

async fn list(State(state): State<Shared>, headers: HeaderMap, Query(params): Params) -> Response {
    assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
    assert_eq!(params["labelIds"], LABEL);
    assert_eq!(params["maxResults"], "8");
    let mut mailbox = state.lock().unwrap();
    let start = match params.get("pageToken").map(String::as_str) {
        None => 0,
        Some("next+/8") => 8,
        Some("next+/16") => 16,
        _ => panic!("unexpected continuation"),
    };
    mailbox.lists.push(start);
    let visible = mailbox
        .current
        .iter()
        .copied()
        .filter(|id| Some(*id) != mailbox.omit)
        .collect::<Vec<_>>();
    let items = visible
        .iter()
        .skip(start)
        .take(8)
        .map(|id| json!({"id":id.to_string()}))
        .collect::<Vec<_>>();
    let mut data = json!({"messages":items,"resultSizeEstimate":visible.len()});
    if start + 8 < visible.len() {
        data["nextPageToken"] = format!("next+/{}", start + 8).into();
    }
    match mailbox.trouble {
        "mixed" => data["error"] = json!({"code":503}),
        "token" => {
            let bad = json!({"error":{"code":400,"errors":[
                {"reason":"invalid","locationType":"parameter","location":"pageToken"}
            ]}});
            return (StatusCode::BAD_REQUEST, Json(bad)).into_response();
        }
        "repeated" => data["nextPageToken"] = params["pageToken"].clone().into(),
        "overlap" => data["messages"] = json!([{"id":"107"}]),
        _ => {}
    }
    Json(data).into_response()
}

async fn get_mail(
    State(state): State<Shared>,
    Path(id): Path<u64>,
    headers: HeaderMap,
    Query(params): Params,
) -> Response {
    let mut mailbox = state.lock().unwrap();
    let current = mailbox.current.contains(&id);
    let labels = if current {
        json!(["INBOX", LABEL])
    } else {
        json!(["INBOX"])
    };
    let mut data = json!({"id":id.to_string(),"labelIds":labels});
    if params["format"] == "full" {
        assert_eq!(params.len(), 1);
        if mailbox.trouble == "unlabeled" && id == 108 {
            data["labelIds"] = json!(["INBOX"]);
        }
        if headers[header::AUTHORIZATION] != "Bearer fixture-reader" {
            assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
            mailbox.full.push(id);
        }
        data["historyId"] = if mailbox.trouble == "overlap" {
            "222"
        } else {
            "111"
        }
        .into();
        data["internalDate"] = "1730000000123".into();
        data["payload"] = json!({"headers":[{"name":"Subject","value":format!("Renewal {id}")}],"mimeType":"text/plain","body":{"size":0}});
        return Json(data).into_response();
    }
    assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
    assert_eq!(params["format"], "minimal");
    assert_eq!(params["fields"], "id,labelIds");
    assert_eq!(params.len(), 2);
    mailbox.checked.push(id);
    match mailbox.trouble {
        "hidden" => return StatusCode::NOT_FOUND.into_response(),
        "denied" => return StatusCode::FORBIDDEN.into_response(),
        "busy" => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        "throttle" => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "180")],
            )
                .into_response();
        }
        "wrong" => data["id"] = "999".into(),
        "uncertain" => data = json!({"id":id.to_string()}),
        _ => {}
    }
    Json(data).into_response()
}

struct Fixture {
    store: Store,
    owner: Human,
    key: Arc<Keyring>,
    collection: Uuid,
    source: Uuid,
    endpoint: String,
    mailbox: Arc<Mutex<Mailbox>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: sqlx::PgPool) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Service", "Owner").await.unwrap();
        let owner = store.authenticate(&token).await.unwrap();
        let key = notion_tests::keyring();
        let mailbox = Arc::new(Mutex::new(Mailbox {
            current: (100..109).collect(),
            ..Default::default()
        }));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/gmail/v1", socket.local_addr().unwrap());
        let app = Router::new()
            .route("/gmail/v1/users/me/messages", get(list))
            .route("/gmail/v1/users/me/messages/{id}", get(get_mail))
            .with_state(mailbox.clone());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let source = store
            .register_knowledge_source(
                &owner,
                NewSource {
                    provider: PROVIDER.into(),
                    label: "Gmail".into(),
                    endpoint: endpoint.clone(),
                    index_credential: Some("fixture-index".into()),
                },
                Some(&key),
            )
            .await
            .unwrap();
        let collection = store
            .select_source(
                &owner,
                source,
                SelectSource {
                    external_id: LABEL.into(),
                    label: "Help desk".into(),
                    synchronized: true,
                },
            )
            .await
            .unwrap();
        Self {
            store,
            owner,
            key,
            collection,
            source,
            endpoint,
            mailbox,
            server,
        }
    }

    async fn due(&self) {
        sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
            .bind(self.collection)
            .execute(self.store.postgres())
            .await
            .unwrap();
    }
    async fn step(&self) -> SyncStatus {
        self.due().await;
        let db = Store::from_pool(self.store.postgres().clone())
            .await
            .unwrap();
        assert!(poll(&db, &self.key).await.unwrap());
        db.sync_status(&self.owner, self.collection).await.unwrap()
    }
    async fn initial(&self) -> SyncStatus {
        let head = self.step().await;
        assert_eq!((head.state.as_str(), head.pages), ("scanning", 1));
        let done = self.step().await;
        assert_eq!(
            (done.state.as_str(), done.indexed, done.removed),
            ("current", 9, 0)
        );
        done
    }

    async fn subscribe(&self) -> Uuid {
        self.store
            .register_source_notifications(
                &self.owner,
                self.source,
                Registration {
                    revision: 0,
                    source: "mailbox-one".into(),
                    secret: NOTICE_KEY.into(),
                },
                &self.key,
            )
            .await
            .unwrap()
            .subscription
            .unwrap()
    }

    async fn notice(&self, subscription: Uuid, delivery: &str, kind: &str) {
        let connection = self.source;
        let timestamp = Utc::now().timestamp();
        let body = serde_json::to_vec(
            &json!({"provider":PROVIDER,"source":"mailbox-one","collection":LABEL,
            "delivery":delivery,"kind":kind}),
        )
        .unwrap();
        let mut mac = Hmac::<Sha256>::new_from_slice(NOTICE_KEY.as_bytes()).unwrap();
        mac.update(
            format!("oe-knowledge-v1\n{connection}\n{subscription}\n{timestamp}\n").as_bytes(),
        );
        mac.update(&body);
        self.store
            .notify_source(
                connection,
                SignedNotice {
                    subscription,
                    timestamp,
                    signature: &mac.finalize().into_bytes(),
                    body: &body,
                },
                &self.key,
            )
            .await
            .unwrap();
    }

    async fn count_revisions(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM knowledge_revisions")
            .fetch_one(self.store.postgres())
            .await
            .unwrap()
    }

    async fn bind_reader(&self) {
        sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
            .bind(self.owner.id())
            .execute(self.store.postgres())
            .await
            .unwrap();
        self.store
            .bind_source_identity(
                &self.owner,
                self.source,
                openemployee_store::BindSource {
                    principal_id: self.owner.id(),
                    subject: "reader".into(),
                    credential: "fixture-reader".into(),
                    expires_at: Utc::now() + chrono::Duration::hours(1),
                },
                &self.key,
            )
            .await
            .unwrap();
    }

    async fn read(
        &self,
        id: &str,
    ) -> (
        openemployee_store::SourceAccess,
        openemployee_store::ReadCheck,
        KnowledgeDocument,
    ) {
        let (permit, items) = self
            .store
            .source_candidates(&self.owner, self.collection, id)
            .await
            .unwrap();
        let (item, revision) = &items[0];
        assert_eq!(item, id);
        let proof = self
            .store
            .begin_source_read(&self.owner, &permit, item, revision)
            .await
            .unwrap();
        let reader =
            openemployee_connectors::Client::new(PROVIDER, &self.endpoint, "fixture-reader")
                .unwrap();
        let doc = sync::normalize(reader.read_located(LABEL, id).await.unwrap(), LABEL).unwrap();
        (permit, proof, doc)
    }

    async fn prove(&self, id: &str) -> Uuid {
        let (permit, proof, doc) = self.read(id).await;
        assert!(
            self.store
                .confirm_source_read(&self.owner, &permit, proof, &doc)
                .await
                .unwrap()
        );
        self.store
            .search_knowledge(
                &self.owner,
                KnowledgeQuery {
                    query: id.into(),
                    collection_id: Some(self.collection),
                    limit: Some(1),
                },
            )
            .await
            .unwrap()[0]
            .citation_id
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn shifted_mailbox_does_not_tombstone_a_still_labeled_message(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let before = f.initial().await;
    assert_eq!(f.step().await.pages, 1);
    f.mailbox.lock().unwrap().current.remove(0);
    let omitted = f.step().await;
    assert_eq!(
        (omitted.indexed, omitted.removed),
        (9, 0),
        "the last message still has the selected label"
    );
    assert_eq!(omitted.state, "cursor_expired");
    assert_eq!(omitted.completed_at, before.completed_at);
    let recovered = f.step().await;
    assert_eq!(
        (
            recovered.state.as_str(),
            recovered.indexed,
            recovered.removed
        ),
        ("current", 8, 1)
    );
    let retired: Vec<String> =
        sqlx::query_scalar("SELECT external_id FROM knowledge_objects WHERE removed")
            .fetch_all(f.store.postgres())
            .await
            .unwrap();
    assert_eq!(retired, ["100"]);
    let mailbox = f.mailbox.lock().unwrap();
    assert_eq!(mailbox.checked, [108, 100]);
    assert_eq!(mailbox.lists, [0, 8, 0, 8, 0]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn label_loss_between_list_and_full_read_requires_a_fresh_confirmation(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let before = f.initial().await;
    f.bind_reader().await;
    let held = f.prove("108").await;
    assert_eq!(f.step().await.pages, 1);
    f.mailbox.lock().unwrap().trouble = "unlabeled";
    let denied = f.step().await;
    assert_eq!(
        (
            denied.state.as_str(),
            denied.pages,
            denied.indexed,
            denied.removed
        ),
        ("denied", 1, 9, 0)
    );
    assert_eq!(denied.completed_at, before.completed_at);
    assert!(f.store.checked_citation(&f.owner, held).await.is_err());
    {
        let mut mailbox = f.mailbox.lock().unwrap();
        assert!(mailbox.checked.is_empty());
        mailbox.current.pop();
        mailbox.trouble = "";
    }
    let done = f.step().await;
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", 8, 1)
    );
    assert_eq!(f.count_revisions().await, 9);
    let mailbox = f.mailbox.lock().unwrap();
    assert_eq!(mailbox.checked, [108]);
    assert_eq!(mailbox.lists, [0, 8, 0, 8, 8]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn gmail_does_not_use_an_ambiguous_omission_as_a_tombstone_or_a_reader_grant(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool).await;
    let before = f.initial().await;
    f.bind_reader().await;
    let visible = f.prove("100").await;
    let held = f.prove("108").await;
    f.mailbox.lock().unwrap().omit = Some(108);
    for (trouble, expected) in [
        ("hidden", "missing"),
        ("denied", "denied"),
        ("busy", "unavailable"),
        ("wrong", "malformed"),
        ("uncertain", "malformed"),
    ] {
        f.mailbox.lock().unwrap().trouble = trouble;
        let status = f.step().await;
        assert_eq!(
            (status.state.as_str(), status.indexed, status.removed),
            (expected, 9, 0)
        );
        assert_eq!(status.completed_at, before.completed_at);
        assert!(f.store.checked_citation(&f.owner, held).await.is_err());
        assert!(f.store.checked_citation(&f.owner, visible).await.is_ok());
    }
    let (permit, pending, doc) = f.read("108").await;
    f.mailbox.lock().unwrap().trouble = "denied";
    assert_eq!(f.step().await.state, "denied");
    assert!(
        !f.store
            .confirm_source_read(&f.owner, &permit, pending, &doc)
            .await
            .unwrap()
    );
    {
        let mut mailbox = f.mailbox.lock().unwrap();
        mailbox.omit = None;
        mailbox.trouble = "";
    }
    f.initial().await;
    assert!(f.store.checked_citation(&f.owner, held).await.is_err());
    assert_eq!(f.prove("108").await, held);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn gmail_retries_partial_pages_but_discards_overlapping_or_rejected_continuations(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool).await;
    let before = f.initial().await;
    for trouble in ["token", "repeated", "overlap"] {
        assert_eq!(f.step().await.pages, 1);
        f.mailbox.lock().unwrap().trouble = "mixed";
        let failed = f.step().await;
        assert_eq!(
            (failed.state.as_str(), failed.pages, failed.pending_recheck),
            ("malformed", 1, Some(1))
        );
        f.mailbox.lock().unwrap().trouble = trouble;
        let reset = f.step().await;
        assert_eq!(
            (
                reset.state.as_str(),
                reset.pages,
                reset.indexed,
                reset.removed
            ),
            ("cursor_expired", 0, 9, 0)
        );
        assert_eq!(reset.completed_at, before.completed_at);
        assert_eq!(f.count_revisions().await, 9);
        f.mailbox.lock().unwrap().trouble = "";
    }
    f.initial().await;
    let mailbox = f.mailbox.lock().unwrap();
    assert!(mailbox.checked.is_empty());
    assert_eq!(mailbox.lists, [0, 8, 0, 8, 8, 0, 8, 8, 0, 8, 8, 0, 8]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn gmail_notices_fence_stale_moves_and_do_not_override_backoff(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let initial = f.initial().await;
    let sub = f.subscribe().await;
    f.mailbox.lock().unwrap().current.pop();
    f.due().await;
    let mut old = f.store.claim_scan().await.unwrap().unwrap();
    let page = old.checked_departure_page(&f.store, &f.key).await.unwrap();
    assert_eq!(f.mailbox.lock().unwrap().checked, [108]);
    // A new access warning invalidates this lease before its move commits.
    f.notice(sub, "one", "withdrawn").await;
    f.notice(sub, "one", "withdrawn").await;
    let docs = page
        .items
        .into_iter()
        .map(|row| sync::normalize(row, LABEL).unwrap())
        .collect();
    assert!(f.store.finish_scan(&old, &f.key, docs, None).await.is_err());
    assert!(f.store.fail_scan(&old, "missing", None).await.is_err());
    f.mailbox.lock().unwrap().trouble = "throttle";
    let wait = f.step().await;
    assert!(wait.refresh_required);
    assert_eq!(
        (wait.state.as_str(), wait.indexed, wait.removed),
        ("throttled", 9, 0)
    );
    assert_eq!(wait.completed_at, initial.completed_at);
    assert!(wait.due_at > Utc::now() + chrono::Duration::seconds(150));
    f.notice(sub, "two", "changed").await;
    f.notice(sub, "two", "changed").await;
    let reopened = Store::from_pool(f.store.postgres().clone()).await.unwrap();
    assert!(!poll(&reopened, &f.key).await.unwrap());
    assert_eq!(
        reopened
            .sync_status(&f.owner, f.collection)
            .await
            .unwrap()
            .due_at,
        wait.due_at
    );
    {
        let mut mailbox = f.mailbox.lock().unwrap();
        mailbox.current.push(108);
        mailbox.trouble = "";
    }
    let head = f.step().await;
    assert!(head.refresh_required);
    let done = f.step().await;
    assert!(!done.refresh_required);
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", 9, 0)
    );
    assert_eq!(f.count_revisions().await, 9);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM knowledge_notice_receipts")
            .fetch_one(f.store.postgres())
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks")
            .fetch_one(f.store.postgres())
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn gmail_resumes_large_label_removals_with_eight_checks_per_poll(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    f.mailbox.lock().unwrap().current = (100..117).collect();
    assert_eq!(f.step().await.pages, 1);
    assert_eq!(f.step().await.pages, 2);
    let prior = f.step().await;
    assert_eq!((prior.state.as_str(), prior.indexed), ("current", 17));
    {
        let mut mailbox = f.mailbox.lock().unwrap();
        mailbox.current.truncate(8);
        mailbox.lists.clear();
        mailbox.full.clear();
    }
    let batch = f.step().await;
    assert_eq!(
        (batch.state.as_str(), batch.removed, batch.pending_recheck),
        ("scanning", 8, Some(1))
    );
    assert_eq!(batch.completed_at, prior.completed_at);
    {
        let mailbox = f.mailbox.lock().unwrap();
        assert_eq!(
            mailbox.lists.len() + mailbox.full.len() + mailbox.checked.len(),
            17
        );
        assert_eq!(mailbox.checked, (108..116).collect::<Vec<_>>());
    }
    let done = f.step().await;
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", 8, 9)
    );
    assert_eq!(f.count_revisions().await, 17);
    let mailbox = f.mailbox.lock().unwrap();
    assert_eq!(mailbox.lists, [0]);
    assert_eq!(mailbox.full, (100..108).collect::<Vec<_>>());
    assert_eq!(mailbox.checked, (108..117).collect::<Vec<_>>());
}
