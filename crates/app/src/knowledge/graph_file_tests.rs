use super::*;
use axum::extract::OriginalUri;
use openemployee_store::{Human, Keyring, NewSource, SelectSource, SyncStatus};
use std::sync::{Arc, Mutex};

const COLLECTION: &str = "drive|folder";

#[derive(Default)]
struct Library {
    order: Vec<usize>,
    trouble: &'static str,
    checks: Vec<usize>,
    requests: usize,
}

fn file(index: usize) -> Value {
    json!({"id":format!("file{index}"),"name":format!("Invoice {index}"),
        "webUrl":format!("https://tenant.sharepoint.com/files/{index}"),
        "file":{"mimeType":"text/plain"},"eTag":"v1",
        "lastModifiedDateTime":"2026-08-12T01:00:00Z",
        "parentReference":{"driveId":"drive","id":"folder"}})
}

async fn graph(
    State(state): State<Arc<Mutex<Library>>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let mut library = state.lock().unwrap();
    library.requests += 1;
    if let Some(id) = uri.path().strip_prefix("/download/") {
        assert!(!headers.contains_key(header::AUTHORIZATION));
        return format!("Invoice file{id}").into_response();
    }
    let reader = headers[header::AUTHORIZATION] == "Bearer fixture-reader";
    if !reader {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
    }
    let host = headers["host"].to_str().unwrap();
    if uri.path().ends_with("/items/folder/children") {
        assert!(!reader);
        assert_eq!(query["$top"], "4");
        let start = query.get("$skipToken").map_or(0, |v| {
            v.strip_prefix("page+").unwrap().parse::<usize>().unwrap()
        });
        let items = library
            .order
            .iter()
            .skip(start)
            .take(4)
            .copied()
            .map(file)
            .collect::<Vec<_>>();
        let mut page = json!({"value":items});
        if start + 4 < library.order.len() {
            page["@odata.nextLink"] = json!(format!(
                "http://{host}{}?$skiptoken=page%2B{}",
                uri.path(),
                start + 4
            ));
        }
        return Json(page).into_response();
    }

    let id = uri
        .path()
        .rsplit_once("/items/file")
        .unwrap()
        .1
        .parse::<usize>()
        .unwrap();
    let mut row = file(id);
    if query["$select"] == "id,parentReference,deleted,remoteItem" {
        assert!(!reader);
        library.checks.push(id);
        match library.trouble {
            "masked" => return StatusCode::NOT_FOUND.into_response(),
            "throttled" => {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(header::RETRY_AFTER, "180")],
                )
                    .into_response();
            }
            "wrong-drive" => row["parentReference"]["driveId"] = "new-drive".into(),
            "shortcut" => row["remoteItem"] = json!({"id":"other"}),
            _ if !library.order.contains(&id) => row["parentReference"]["id"] = "archive".into(),
            _ => {}
        }
    } else {
        assert!(library.order.contains(&id));
        if query["$select"].ends_with("@microsoft.graph.downloadUrl") {
            row["@microsoft.graph.downloadUrl"] = json!(format!("http://{host}/download/{id}"));
        }
    }
    Json(row).into_response()
}

struct Folder {
    store: Store,
    key: Arc<Keyring>,
    owner: Human,
    collection: Uuid,
    source: Uuid,
    endpoint: String,
    library: Arc<Mutex<Library>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Folder {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Folder {
    async fn new(pool: sqlx::PgPool, provider: &str) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let admin = store.bootstrap("Accounts", "Owner").await.unwrap();
        let owner = store.authenticate(&admin).await.unwrap();
        let key = notion_tests::keyring();
        let library = Arc::new(Mutex::new(Library {
            order: (0..6).collect(),
            ..Default::default()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = if provider == "onedrive" {
            "me"
        } else {
            "sites/Acme"
        };
        let endpoint = format!(
            "http://{}/v1.0/{base}/drive",
            listener.local_addr().unwrap()
        );
        let app = Router::new()
            .fallback(get(graph))
            .with_state(library.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let source = store
            .register_knowledge_source(
                &owner,
                NewSource {
                    label: "Documents".into(),
                    provider: provider.into(),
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
                    label: "Invoices".into(),
                    external_id: COLLECTION.into(),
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
            endpoint,
            library,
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
        assert_eq!(self.step().await.state, "scanning");
        let initial = self.step().await;
        assert_eq!(
            (initial.state.as_str(), initial.indexed, initial.removed),
            ("current", 6, 0)
        );
        initial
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
        let (object, revision) = &items[0];
        assert_eq!(object, id);
        let proof = self
            .store
            .begin_source_read(&self.owner, &access, object, revision)
            .await
            .unwrap();
        let reader =
            openemployee_connectors::Client::new("sharepoint", &self.endpoint, "fixture-reader")
                .unwrap();
        let doc = sync::normalize(
            reader.read_located(COLLECTION, id).await.unwrap(),
            COLLECTION,
        )
        .unwrap();
        assert!(
            self.store
                .confirm_source_read(&self.owner, &access, proof, &doc)
                .await
                .unwrap()
        );
        self.store
            .search_knowledge(
                &self.owner,
                KnowledgeQuery {
                    query: id.into(),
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
async fn sharepoint_ambiguous_departures_suspend_only_pending_items_until_rechecked(
    pool: sqlx::PgPool,
) {
    let f = Folder::new(pool, "sharepoint").await;
    let before = f.initial().await;
    f.bind_reader().await;
    let kept = f.prove("file0").await;
    let hidden = f.prove("file4").await;
    f.library.lock().unwrap().order.truncate(4);
    for (problem, reason) in [
        ("masked", "missing"),
        ("wrong-drive", "denied"),
        ("shortcut", "denied"),
        ("throttled", "throttled"),
    ] {
        f.library.lock().unwrap().trouble = problem;
        let status = f.step().await;
        assert_eq!(
            (status.state.as_str(), status.indexed, status.removed),
            (reason, 6, 0)
        );
        assert_eq!(status.completed_at, before.completed_at);
        assert!(f.store.checked_citation(&f.owner, hidden).await.is_err());
        assert!(f.store.checked_citation(&f.owner, kept).await.is_ok());
        if reason == "throttled" {
            assert!(status.due_at > Utc::now() + chrono::Duration::seconds(150));
            assert!(!poll(&f.store, &f.key).await.unwrap());
        }
    }
    let mut stale = {
        f.library.lock().unwrap().trouble = "";
        f.due().await;
        f.store.claim_scan().await.unwrap().unwrap()
    };
    let checked = stale
        .checked_departure_page(&f.store, &f.key)
        .await
        .unwrap();
    assert_eq!(checked.items.len(), 4);
    // The old response said both files moved; they returned before the next lease.
    sqlx::query(
        "UPDATE knowledge_sync SET lease_until=now()-interval '1 second' WHERE collection_id=$1",
    )
    .bind(f.collection)
    .execute(f.store.postgres())
    .await
    .unwrap();
    f.library.lock().unwrap().order.extend([4, 5]);
    f.initial().await;
    let docs = checked
        .items
        .into_iter()
        .map(|item| sync::normalize(item, COLLECTION).unwrap())
        .collect();
    assert!(
        f.store
            .finish_scan(&stale, &f.key, docs, None)
            .await
            .is_err()
    );
    assert!(f.store.fail_scan(&stale, "denied", None).await.is_err());
    assert!(f.store.checked_citation(&f.owner, hidden).await.is_err());
    assert_eq!(f.prove("file4").await, hidden);
    assert_eq!(f.library.lock().unwrap().checks, [4, 4, 4, 4, 4, 5]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn graph_scan_bounds_vanished_items_and_restarts_with_a_metadata_only_tail(
    pool: sqlx::PgPool,
) {
    let f = Folder::new(pool, "sharepoint").await;
    f.library.lock().unwrap().order = (0..13).collect();
    for _ in 0..3 {
        assert_eq!(f.step().await.state, "scanning");
    }
    let first = f.step().await;
    assert_eq!(first.indexed, 13);
    {
        let mut files = f.library.lock().unwrap();
        files.order.truncate(4);
        files.requests = 0;
    }
    let pending = f.step().await;
    assert_eq!(
        (
            pending.state.as_str(),
            pending.pending_recheck,
            pending.removed
        ),
        ("scanning", Some(1), 8)
    );
    assert_eq!(pending.completed_at, first.completed_at);
    let limit = openemployee_connectors::manifests()
        .iter()
        .find(|m| m.provider == "sharepoint")
        .unwrap()
        .max_round_trips;
    assert_eq!(f.library.lock().unwrap().requests, limit);
    let final_page = f.step().await;
    assert_eq!(
        (
            final_page.state.as_str(),
            final_page.indexed,
            final_page.removed
        ),
        ("current", 4, 9)
    );
    assert_eq!(f.library.lock().unwrap().requests, limit + 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn onedrive_does_not_delete_a_live_file_behind_a_shifted_page(pool: sqlx::PgPool) {
    let f = Folder::new(pool, "onedrive").await;
    let initial = f.initial().await;
    assert_eq!(f.step().await.state, "scanning");
    // File zero moved out after page one. File four is now behind the saved token.
    f.library.lock().unwrap().order.remove(0);
    let stopped = f.step().await;
    assert_eq!(stopped.removed, 0, "listing shift hid a live file");
    assert_eq!(stopped.completed_at, initial.completed_at);
    assert_eq!(stopped.state, "cursor_expired");
    assert_eq!(f.library.lock().unwrap().checks, [4]);
    assert_eq!(f.step().await.state, "scanning");
    let done = f.step().await;
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", 5, 1)
    );
    let gone: Vec<String> =
        sqlx::query_scalar("SELECT external_id FROM knowledge_objects WHERE removed")
            .fetch_all(f.store.postgres())
            .await
            .unwrap();
    assert_eq!(gone, ["file0"]);
    assert_eq!(f.library.lock().unwrap().checks, [4, 0]);
}
