use super::*;
use axum::extract::OriginalUri;
use openemployee_store::{Human, Keyring, NewSource, SelectSource, SyncStatus};
use std::sync::{Arc, Mutex};

const FOLDER: &str = "renewals";
const PATH: &str = "/v1.0/me/mailFolders/renewals/messages";
const PREFER: &str = "IdType=\"ImmutableId\", outlook.body-content-type=\"text\"";

#[derive(Default)]
struct Mailbox {
    order: Vec<usize>,
    checks: Vec<String>,
    omitted: Option<usize>,
    trouble: &'static str,
}

fn message(n: usize) -> Value {
    json!({"id":format!("note-{n:02}"),"parentFolderId":FOLDER,"subject":format!("Renewal {n}"),
        "body":{"contentType":"text","content":format!("Plan {n}")},
        "changeKey":format!("v{n}"),"lastModifiedDateTime":"2026-08-12T01:00:00Z"})
}

async fn outlook(
    State(mail): State<Arc<Mutex<Mailbox>>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let reader = headers[header::AUTHORIZATION] == "Bearer fixture-reader";
    if !reader {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
    }
    assert_eq!(headers["prefer"], PREFER);
    let mut mail = mail.lock().unwrap();
    if reader {
        let number = uri
            .path()
            .strip_prefix("/v1.0/me/mailFolders/renewals/messages/note-")
            .unwrap()
            .parse()
            .unwrap();
        assert!(mail.order.contains(&number));
        return Json(message(number)).into_response();
    }
    if uri.path() == PATH {
        assert_eq!(
            query["$select"],
            "id,parentFolderId,subject,body,lastModifiedDateTime,changeKey,webLink"
        );
        assert_eq!(query["$top"], "25");
        let skip = query
            .get("$skip")
            .map_or(0, |s| s.parse::<usize>().unwrap());
        let rows = mail
            .order
            .iter()
            .skip(skip)
            .take(25)
            .copied()
            .filter(|n| Some(*n) != mail.omitted)
            .map(message)
            .collect::<Vec<_>>();
        let mut body = json!({"value":rows});
        if skip + 25 < mail.order.len() {
            body["@odata.nextLink"] = json!(format!(
                "http://{}{PATH}?$skip={}&$top=25",
                headers["host"].to_str().unwrap(),
                skip + 25
            ));
        }
        return Json(body).into_response();
    }
    let id = uri.path().strip_prefix("/v1.0/me/messages/").unwrap();
    assert_eq!(query["$select"], "id,parentFolderId");
    assert_eq!(query.len(), 1);
    mail.checks.push(id.to_owned());
    match mail.trouble {
        "denied" => return StatusCode::FORBIDDEN.into_response(),
        "missing" => return StatusCode::NOT_FOUND.into_response(),
        "throttled" => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "120")],
            )
                .into_response();
        }
        "unknown" => return Json(json!({"id":id})).into_response(),
        _ => {}
    }
    let number = id.strip_prefix("note-").unwrap().parse().unwrap();
    let parent = if mail.order.contains(&number) {
        FOLDER
    } else {
        "Archive"
    };
    Json(json!({"id":id,"parentFolderId":parent})).into_response()
}

struct Folder {
    store: Store,
    key: Arc<Keyring>,
    owner: Human,
    collection: Uuid,
    source: Uuid,
    base: String,
    mail: Arc<Mutex<Mailbox>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Folder {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Folder {
    async fn new(pool: sqlx::PgPool) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let admin = store.bootstrap("Example", "Operator").await.unwrap();
        let owner = store.authenticate(&admin).await.unwrap();
        let key = notion_tests::keyring();
        let mail = Arc::new(Mutex::new(Mailbox {
            order: (0..27).collect(),
            ..Default::default()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1.0", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/v1.0/me/{*path}", get(outlook))
            .with_state(mail.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let source = store
            .register_knowledge_source(
                &owner,
                NewSource {
                    label: "Outlook".into(),
                    provider: "microsoft.graph".into(),
                    endpoint: base.clone(),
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
                    label: "Renewals".into(),
                    external_id: FOLDER.into(),
                    synchronized: true,
                },
            )
            .await
            .unwrap();
        Self {
            store,
            key,
            owner,
            collection,
            source,
            base,
            mail,
            server,
        }
    }

    async fn poll(&self) -> SyncStatus {
        sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
            .bind(self.collection)
            .execute(self.store.postgres())
            .await
            .unwrap();
        let store = Store::from_pool(self.store.postgres().clone())
            .await
            .unwrap();
        assert!(poll(&store, &self.key).await.unwrap());
        store
            .sync_status(&self.owner, self.collection)
            .await
            .unwrap()
    }

    async fn original(&self) -> SyncStatus {
        assert_eq!(self.poll().await.state, "scanning");
        let status = self.poll().await;
        assert_eq!(
            (status.state.as_str(), status.indexed, status.removed),
            ("current", 27, 0)
        );
        status
    }

    async fn enable_reader(&self) {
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
                    subject: "Owner".into(),
                    credential: "fixture-reader".into(),
                    expires_at: Utc::now() + chrono::Duration::hours(1),
                },
                &self.key,
            )
            .await
            .unwrap();
    }

    async fn prove(&self, id: &str) -> Uuid {
        let (access, items) = self
            .store
            .source_candidates(&self.owner, self.collection, id)
            .await
            .unwrap();
        let (item, revision) = &items[0];
        assert_eq!(item, id);
        let check = self
            .store
            .begin_source_read(&self.owner, &access, item, revision)
            .await
            .unwrap();
        let client =
            openemployee_connectors::Client::new("microsoft.graph", &self.base, "fixture-reader")
                .unwrap();
        let doc = sync::normalize(client.read_located(FOLDER, id).await.unwrap(), FOLDER).unwrap();
        assert!(
            self.store
                .confirm_source_read(&self.owner, &access, check, &doc)
                .await
                .unwrap()
        );
        self.store
            .search_knowledge(
                &self.owner,
                KnowledgeQuery {
                    query: id.to_owned(),
                    collection_id: Some(self.collection),
                    limit: None,
                },
            )
            .await
            .unwrap()[0]
            .citation_id
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn moving_a_message_between_offsets_cannot_remove_the_next_live_message(pool: sqlx::PgPool) {
    let f = Folder::new(pool).await;
    let before = f.original().await;
    assert_eq!(f.poll().await.state, "scanning");
    // The first message leaves the folder. Offset 25 now returns 26,
    // skipping 25 even though it is still in the folder.
    f.mail.lock().unwrap().order.remove(0);
    let stop = f.poll().await;
    assert_eq!(stop.removed, 0, "offset shift deleted a live message");
    assert_eq!(stop.completed_at, before.completed_at);
    assert_eq!(stop.state, "cursor_expired");
    assert_eq!(f.poll().await.state, "scanning");
    let fresh = f.poll().await;
    assert_eq!(
        (fresh.state.as_str(), fresh.indexed, fresh.removed),
        ("current", 26, 1)
    );
    let gone: Vec<String> =
        sqlx::query_scalar("SELECT external_id FROM knowledge_objects WHERE removed")
            .fetch_all(f.store.postgres())
            .await
            .unwrap();
    assert_eq!(gone, ["note-00"]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn missing_but_still_in_the_same_folder_is_not_a_departure(pool: sqlx::PgPool) {
    let f = Folder::new(pool).await;
    let before = f.original().await;
    assert_eq!(f.poll().await.state, "scanning");
    f.mail.lock().unwrap().omitted = Some(25);
    let stop = f.poll().await;
    assert_eq!(
        (stop.state.as_str(), stop.removed, stop.completed_at),
        ("cursor_expired", 0, before.completed_at)
    );
    assert_eq!(f.mail.lock().unwrap().checks, ["note-25"]);
    f.mail.lock().unwrap().omitted = None;
    f.original().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn folder_moves_are_bounded_and_an_ambiguous_tail_keeps_the_checkpoint(pool: sqlx::PgPool) {
    let f = Folder::new(pool).await;
    let before = f.original().await;
    f.enable_reader().await;
    let moved = f.prove("note-26").await;
    let kept = f.prove("note-00").await;
    f.mail.lock().unwrap().order.truncate(17);
    let first = f.poll().await;
    assert_eq!(
        (first.state.as_str(), first.removed, first.pending_recheck),
        ("scanning", 8, Some(2))
    );
    assert_eq!(f.mail.lock().unwrap().checks.len(), 8);
    assert!(f.store.checked_citation(&f.owner, moved).await.is_err());
    assert!(f.store.checked_citation(&f.owner, kept).await.is_ok());
    for (trouble, reason) in [
        ("unknown", "malformed"),
        ("denied", "denied"),
        ("missing", "missing"),
        ("throttled", "throttled"),
    ] {
        f.mail.lock().unwrap().trouble = trouble;
        let failed = f.poll().await;
        assert_eq!(failed.state, reason);
        assert_eq!(
            (failed.pages, failed.removed, failed.completed_at),
            (1, 8, before.completed_at)
        );
        if reason == "throttled" {
            assert!(failed.due_at > Utc::now() + chrono::Duration::seconds(100));
            assert!(!poll(&f.store, &f.key).await.unwrap());
        }
    }
    f.mail.lock().unwrap().trouble = "";
    let last = f.poll().await;
    assert_eq!(
        (last.state.as_str(), last.indexed, last.removed),
        ("current", 17, 10)
    );
    assert_ne!(last.completed_at, before.completed_at);
    assert_eq!(f.mail.lock().unwrap().checks.len(), 14);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_late_move_confirmation_cannot_undo_a_newer_scan(pool: sqlx::PgPool) {
    let f = Folder::new(pool).await;
    f.original().await;
    f.mail.lock().unwrap().order.truncate(25);
    sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
        .bind(f.collection)
        .execute(f.store.postgres())
        .await
        .unwrap();
    let mut old = f.store.claim_scan().await.unwrap().unwrap();
    let page = old.checked_departure_page(&f.store, &f.key).await.unwrap();
    assert!(page.next.is_none());
    assert_eq!(f.mail.lock().unwrap().checks.len(), 2);
    let saved = page
        .items
        .into_iter()
        .map(|d| sync::normalize(d, FOLDER).unwrap())
        .collect();
    sqlx::query(
        "UPDATE knowledge_sync SET lease_until=now()-interval '1 second' WHERE collection_id=$1",
    )
    .bind(f.collection)
    .execute(f.store.postgres())
    .await
    .unwrap();
    f.mail.lock().unwrap().order.extend([25, 26]);
    let current = f.original().await;
    assert!(
        f.store
            .finish_scan(&old, &f.key, saved, None)
            .await
            .is_err()
    );
    assert!(f.store.fail_scan(&old, "denied", None).await.is_err());
    let latest = f.store.sync_status(&f.owner, f.collection).await.unwrap();
    assert_eq!(
        (latest.completed_at, latest.indexed, latest.removed),
        (current.completed_at, 27, 0)
    );
}
