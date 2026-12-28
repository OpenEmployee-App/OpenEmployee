use super::*;
use axum::{body::Bytes, extract::OriginalUri};
use openemployee_store::{Human, Keyring, NewSource, SelectSource, SyncStatus};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy)]
enum Drive {
    Box,
    Dropbox,
    Egnyte,
}
impl Drive {
    fn scope(self) -> (&'static str, &'static str) {
        match self {
            Self::Box => ("box", "7"),
            Self::Dropbox => ("dropbox", "id:root"),
            Self::Egnyte => ("egnyte", "F"),
        }
    }
    fn external(self, n: u64) -> String {
        match self {
            Self::Box => n.to_string(),
            Self::Dropbox => format!("id:{n}"),
            Self::Egnyte => format!("G{n}"),
        }
    }
    fn row(self, n: u64, moved: bool) -> Value {
        let id = self.external(n);
        let name = format!("renewal-{}.txt", n.min(105));
        let folder = if moved { "archive" } else { "billing" };
        match self {
            Self::Box => {
                json!({"type":"file","id":id,"name":name,"parent":{"id":if moved {"9"}else{"7"}},
                "etag":"202","file_version":{"id":"912"},"item_status":"active","modified_at":"2026-06-25T12:00:00Z"})
            }
            Self::Dropbox => {
                json!({".tag":"file","id":id,"name":name,"path_lower":format!("/{folder}/{name}"),
                "rev":"v1","is_downloadable":true,"server_modified":"2026-03-22T08:01:23Z"})
            }
            Self::Egnyte => {
                json!({"group_id":id,"entry_id":"v1","name":name,"path":format!("/Shared/{folder}/{name}"),
                "last_modified":"Tue, 10 Nov 2026 18:00:00 GMT"})
            }
        }
    }
}

#[derive(Default)]
struct Files {
    replaced: bool,
    trouble: &'static str,
    requests: usize,
    checked: usize,
    prefix_moved: bool,
}
type Shared = Arc<Mutex<Files>>;

fn text(id: &str) -> String {
    let number = id
        .trim_start_matches("id:")
        .trim_start_matches('G')
        .parse::<u64>()
        .unwrap();
    format!("Renewal {} document", number.min(105))
}

async fn serve(
    State((drive, remote)): State<(Drive, Shared)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(args): Query<std::collections::HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let mut files = remote.lock().unwrap();
    files.requests += 1;
    let path = uri.path();
    if let Some(id) = path.strip_prefix("/download/") {
        assert!(headers.get(header::AUTHORIZATION).is_none());
        return text(id).into_response();
    }
    let personal = headers[header::AUTHORIZATION] == "Bearer fixture-reader";
    if !personal {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
    }
    let arg: Value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };
    let folder = if files.prefix_moved {
        "archive"
    } else {
        "billing"
    };
    let listing = match path {
        "/folders/7/items" => Some(if args.contains_key("marker") { 4 } else { 0 }),
        "/files/list_folder" => Some(0),
        "/files/list_folder/continue" => {
            assert_eq!(arg["cursor"], "after+/4");
            if files.trouble == "reset" {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({"error":{".tag":"reset"}})),
                )
                    .into_response();
            }
            Some(4)
        }
        "/fs/ids/folder/F" if args["list_content"] == "true" => {
            Some(args["offset"].parse::<usize>().unwrap())
        }
        _ => None,
    };
    if let Some(start) = listing {
        assert!(!personal);
        let rows = (101..=105)
            .skip(start)
            .take(4)
            .map(|n| {
                let id = if n == 105 && files.replaced { 106 } else { n };
                drive.row(id, false)
            })
            .collect::<Vec<_>>();
        let mut data = match drive {
            Drive::Box => json!({"entries":rows,"next_marker":(start==0).then_some("after+/4")}),
            Drive::Dropbox => json!({"entries":rows,"has_more":start==0,"cursor":"after+/4"}),
            Drive::Egnyte => {
                json!({"is_folder":true,"folder_id":"F","path":format!("/Shared/{folder}"),"files":rows,"folders":[]})
            }
        };
        if files.trouble == "partial" {
            data["error"] = "incomplete".into();
        }
        return Json(data).into_response();
    }
    if path == "/fs/ids/folder/F" {
        return Json(json!({"folder_id":"F","is_folder":true,"path":format!("/Shared/{folder}")}))
            .into_response();
    }
    if path == "/files/get_metadata" && arg["path"] == "id:root" {
        return Json(json!({".tag":"folder","id":"id:root","path_lower":format!("/{folder}")}))
            .into_response();
    }
    if path.ends_with("/content") {
        let n = path
            .trim_start_matches("/files/")
            .trim_end_matches("/content");
        assert_eq!(args["version"], "912");
        return (
            StatusCode::FOUND,
            [(header::LOCATION, format!("/download/{n}"))],
        )
            .into_response();
    }
    if path == "/files/download" {
        let value: Value =
            serde_json::from_str(headers["dropbox-api-arg"].to_str().unwrap()).unwrap();
        return text(value["path"].as_str().unwrap()).into_response();
    }
    if let Some(id) = path.strip_prefix("/fs-content/ids/file/") {
        return text(id).into_response();
    }
    let n: u64 = match drive {
        Drive::Box => path.strip_prefix("/files/").unwrap(),
        Drive::Dropbox => arg["path"].as_str().unwrap().strip_prefix("id:").unwrap(),
        Drive::Egnyte => path.strip_prefix("/fs/ids/file/G").unwrap(),
    }
    .parse()
    .unwrap();
    if n == 105 && files.replaced {
        files.checked += 1;
        match files.trouble {
            "denied" => return StatusCode::FORBIDDEN.into_response(),
            "missing" => return StatusCode::NOT_FOUND.into_response(),
            "throttle" => {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(header::RETRY_AFTER, "180")],
                )
                    .into_response();
            }
            "wrong" => return Json(drive.row(106, true)).into_response(),
            "live" => return Json(drive.row(n, false)).into_response(),
            "relocated" => files.prefix_moved = true,
            _ => {}
        }
        return Json(drive.row(n, true)).into_response();
    }
    Json(drive.row(n, false)).into_response()
}

struct Fixture {
    store: Store,
    owner: Human,
    key: Arc<Keyring>,
    collection: Uuid,
    source: Uuid,
    endpoint: String,
    remote: Shared,
    drive: Drive,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: sqlx::PgPool, drive: Drive) -> Self {
        let (provider, scope) = drive.scope();
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Service", "Owner").await.unwrap();
        let owner = store.authenticate(&token).await.unwrap();
        let key = notion_tests::keyring();
        let remote = Arc::new(Mutex::new(Files::default()));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", socket.local_addr().unwrap());
        let app = Router::new()
            .fallback(axum::routing::any(serve))
            .with_state((drive, remote.clone()));
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let source = store
            .register_knowledge_source(
                &owner,
                NewSource {
                    provider: provider.into(),
                    label: "Shared files".into(),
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
                    external_id: scope.into(),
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
            remote,
            drive,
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
            ("current", 5, 0)
        );
        done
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
        assert_eq!(item, &self.drive.external(id.parse().unwrap()));
        let proof = self
            .store
            .begin_source_read(&self.owner, &permit, item, revision)
            .await
            .unwrap();
        let reader = openemployee_connectors::Client::new(
            self.drive.scope().0,
            &self.endpoint,
            "fixture-reader",
        )
        .unwrap();
        let doc = sync::normalize(
            reader
                .read_located(self.drive.scope().1, item)
                .await
                .unwrap(),
            self.drive.scope().1,
        )
        .unwrap();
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

async fn replacement(pool: sqlx::PgPool, drive: Drive) {
    let f = Fixture::new(pool, drive).await;
    let before = f.initial().await;
    f.bind_reader().await;
    let held = f.prove("105").await;
    let (permit, pending, doc) = f.read("105").await;
    f.remote.lock().unwrap().replaced = true;
    assert_eq!(f.step().await.pages, 1);
    for (problem, reason) in [
        ("partial", "malformed"),
        ("wrong", "malformed"),
        ("missing", "missing"),
        ("denied", "denied"),
        ("throttle", "throttled"),
    ] {
        f.remote.lock().unwrap().trouble = problem;
        let wait = f.step().await;
        assert_eq!(
            (wait.state.as_str(), wait.pages, wait.indexed, wait.removed),
            (reason, 1, 5, 0),
            "{problem}"
        );
        assert_eq!(wait.completed_at, before.completed_at);
        if problem == "throttle" {
            assert!(wait.due_at > Utc::now() + chrono::Duration::seconds(150));
            let db = Store::from_pool(f.store.postgres().clone()).await.unwrap();
            assert!(!poll(&db, &f.key).await.unwrap());
        }
    }
    assert!(
        !f.store
            .confirm_source_read(&f.owner, &permit, pending, &doc)
            .await
            .unwrap()
    );
    assert!(f.store.checked_citation(&f.owner, held).await.is_err());
    f.remote.lock().unwrap().trouble = "live";
    assert_eq!(f.step().await.state, "cursor_expired");
    if !matches!(drive, Drive::Box) {
        f.remote.lock().unwrap().trouble = "relocated";
        assert_eq!(f.step().await.pages, 1);
        assert_eq!(f.step().await.state, "cursor_expired");
    }
    {
        let mut files = f.remote.lock().unwrap();
        files.prefix_moved = false;
        files.trouble = "";
    }
    assert_eq!(f.step().await.pages, 1);
    f.due().await;
    let mut old = f.store.claim_scan().await.unwrap().unwrap();
    let page = old.checked_departure_page(&f.store, &f.key).await.unwrap();
    sqlx::query(
        "UPDATE knowledge_sync SET lease_until=now()-interval '1 second' WHERE collection_id=$1",
    )
    .bind(f.collection)
    .execute(f.store.postgres())
    .await
    .unwrap();
    f.remote.lock().unwrap().replaced = false;
    let resumed = f.step().await;
    assert_eq!(
        (resumed.state.as_str(), resumed.indexed, resumed.removed),
        ("current", 5, 0)
    );
    let docs = page
        .items
        .into_iter()
        .map(|row| sync::normalize(row, drive.scope().1).unwrap())
        .collect();
    assert!(f.store.finish_scan(&old, &f.key, docs, None).await.is_err());
    assert!(f.store.fail_scan(&old, "denied", None).await.is_err());
    f.remote.lock().unwrap().replaced = true;
    assert_eq!(f.step().await.pages, 1);
    let done = f.step().await;
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", 5, 1)
    );
    let retired: Vec<String> =
        sqlx::query_scalar("SELECT external_id FROM knowledge_objects WHERE removed")
            .fetch_all(f.store.postgres())
            .await
            .unwrap();
    assert_eq!(retired, [drive.external(105)]);
    assert_eq!(f.count_revisions().await, 6);
    assert!(
        f.store
            .search_knowledge(
                &f.owner,
                KnowledgeQuery {
                    query: "105".into(),
                    collection_id: Some(f.collection),
                    limit: Some(1)
                }
            )
            .await
            .unwrap()
            .is_empty()
    );
}
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn box_keeps_a_replacement_distinct_from_its_previous_namesake(pool: sqlx::PgPool) {
    replacement(pool, Drive::Box).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn dropbox_keeps_a_replacement_distinct_from_its_previous_namesake(pool: sqlx::PgPool) {
    replacement(pool, Drive::Dropbox).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn egnyte_keeps_a_replacement_distinct_from_its_previous_namesake(pool: sqlx::PgPool) {
    replacement(pool, Drive::Egnyte).await;
}
