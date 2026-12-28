use super::*;
use axum::{extract::OriginalUri, http::Method};
use openemployee_store::{Human, Keyring, NewSource, SelectSource, SyncStatus};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Objects {
    count: u64,
    problem: &'static str,
    updated: bool,
    calls: usize,
    downloads: Vec<u64>,
    probes: Vec<u64>,
    pages: Vec<usize>,
}
type Shared = Arc<Mutex<Objects>>;
const GOOGLE: &str = "google.cloud_storage";

fn version(n: u64, updated: bool) -> &'static str {
    if n == 100 && updated { "302" } else { "301" }
}
fn object(n: u64, updated: bool, google: bool, text: bool) -> Value {
    let name = format!("docs/{n}.txt");
    let v = version(n, updated);
    if google {
        json!({"name":name,"bucket":"demo","generation":v,"updated":"2026-12-15T12:00:00Z",
            "contentType":if text {"text/plain"}else{"application/pdf"}})
    } else {
        json!({"name":name,"etag":v,"isDirectory":!text})
    }
}

async fn provider(
    State((google, state)): State<(bool, Shared)>,
    OriginalUri(uri): OriginalUri,
    method: Method,
    headers: HeaderMap,
    Query(args): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let mut objects = state.lock().unwrap();
    objects.calls += 1;
    assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
    if !google {
        assert_eq!(headers["x-ms-version"], "2023-11-03");
    }
    let root = if google {
        "/storage/v1/b/demo/o"
    } else {
        "/demo"
    };
    let path = uri.path();
    if path == root {
        assert_eq!(method, Method::GET);
        assert_eq!(args["maxResults"], "4");
        if !google {
            assert_eq!(args["recursive"], "true");
        }
        let start = if let Some(c) = args.get(if google { "pageToken" } else { "continuation" }) {
            c.strip_prefix("after+/").unwrap().parse::<usize>().unwrap()
        } else {
            0
        };
        objects.pages.push(start);
        let rows = (100..100 + objects.count)
            .skip(start)
            .take(4)
            .map(|id| object(id, objects.updated, google, true))
            .collect::<Vec<_>>();
        let next = format!("after+/{}", start + 4);
        let more = start + 4 < objects.count as usize;
        let mut data = if google {
            json!({"items":rows})
        } else {
            json!({"paths":rows})
        };
        if objects.problem == "mixed" {
            data["error"] = json!({"code":403});
        }
        if more {
            if google {
                data["nextPageToken"] = next.into();
            } else {
                return ([("x-ms-continuation", next)], Json(data)).into_response();
            }
        }
        return Json(data).into_response();
    }
    let suffix = path.strip_prefix(root).unwrap();
    let prefix = if google { "/docs%2F" } else { "/docs/" };
    let id = suffix
        .strip_prefix(prefix)
        .unwrap()
        .strip_suffix(".txt")
        .unwrap()
        .parse::<u64>()
        .unwrap();
    if (google && !args.contains_key("alt")) || (!google && method == Method::HEAD) {
        if google {
            assert_eq!(method, Method::GET);
            assert_eq!(args["fields"], "bucket,name,generation,updated,contentType");
        } else {
            assert_eq!(args["action"], "getStatus");
        }
        objects.probes.push(id);
        match objects.problem {
            "missing" => return StatusCode::NOT_FOUND.into_response(),
            "denied" => return StatusCode::FORBIDDEN.into_response(),
            "throttle" => {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(header::RETRY_AFTER, "180")],
                )
                    .into_response();
            }
            _ => {}
        }
        let active = objects.problem == "active";
        if google {
            return Json(object(id, objects.updated, true, active)).into_response();
        }
        return (
            StatusCode::OK,
            [(
                "x-ms-resource-type",
                if active { "file" } else { "directory" },
            )],
        )
            .into_response();
    }
    assert!(id < 100 + objects.count);
    assert_eq!(method, Method::GET);
    objects.downloads.push(id);
    let version = version(id, objects.updated);
    let returned = if objects.problem == "replacement" {
        "998"
    } else {
        version
    };
    let body = format!("Renewal {id} {returned}");
    if google {
        assert_eq!(args["alt"], "media");
        assert_eq!(args["ifGenerationMatch"], version);
        ([("x-goog-generation", returned)], body).into_response()
    } else {
        assert_eq!(headers[header::IF_MATCH], format!("\"{version}\""));
        ([(header::ETAG, format!("\"{returned}\""))], body).into_response()
    }
}

struct Fixture {
    store: Store,
    owner: Human,
    key: Arc<Keyring>,
    collection: Uuid,
    remote: Shared,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: sqlx::PgPool, name: &'static str) -> Self {
        let google = name == GOOGLE;
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Service", "Owner").await.unwrap();
        let owner = store.authenticate(&token).await.unwrap();
        let key = notion_tests::keyring();
        let remote = Arc::new(Mutex::new(Objects {
            count: 18,
            ..Default::default()
        }));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!(
            "http://{}{}",
            socket.local_addr().unwrap(),
            if google {
                "/storage/v1/b/demo"
            } else {
                "/demo"
            }
        );
        let app = Router::new()
            .fallback(axum::routing::any(provider))
            .with_state((google, remote.clone()));
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let source = store
            .register_knowledge_source(
                &owner,
                NewSource {
                    provider: name.into(),
                    label: "Objects".into(),
                    endpoint,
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
                    external_id: "demo".into(),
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
            remote,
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
    async fn count_revisions(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM knowledge_revisions")
            .fetch_one(self.store.postgres())
            .await
            .unwrap()
    }
}

async fn exercise(pool: sqlx::PgPool, name: &'static str) {
    let f = Fixture::new(pool, name).await;
    for pages in 1..=4 {
        assert_eq!(f.step().await.pages, pages);
    }
    let prior = f.step().await;
    assert_eq!(prior.indexed, 18);
    f.remote.lock().unwrap().count = 8;
    assert_eq!(f.step().await.pages, 1);
    f.remote.lock().unwrap().updated = true;
    let changed = f.step().await;
    assert_eq!(
        (changed.state.as_str(), changed.indexed, changed.removed),
        ("cursor_expired", 18, 0)
    );
    assert_eq!(changed.completed_at, prior.completed_at);
    assert_eq!(f.step().await.pages, 1);
    for (problem, reason) in [
        ("mixed", "malformed"),
        ("replacement", "unavailable"),
        ("missing", "missing"),
        ("denied", "denied"),
        ("throttle", "throttled"),
    ] {
        f.remote.lock().unwrap().problem = problem;
        let failed = f.step().await;
        assert_eq!(
            (
                failed.state.as_str(),
                failed.pages,
                failed.indexed,
                failed.removed
            ),
            (reason, 1, 18, 0),
            "{problem}"
        );
        assert_eq!(failed.completed_at, prior.completed_at);
        if problem == "throttle" {
            assert!(failed.due_at > Utc::now() + chrono::Duration::seconds(150));
            let reopened = Store::from_pool(f.store.postgres().clone()).await.unwrap();
            assert!(!poll(&reopened, &f.key).await.unwrap());
        }
    }
    f.remote.lock().unwrap().problem = "active";
    assert_eq!(f.step().await.state, "cursor_expired");
    f.remote.lock().unwrap().problem = "";
    assert_eq!(f.step().await.pages, 1);
    {
        let mut objects = f.remote.lock().unwrap();
        objects.pages.clear();
        objects.probes.clear();
        objects.downloads.clear();
        objects.calls = 0;
    }
    let batch = f.step().await;
    assert_eq!(
        (
            batch.state.as_str(),
            batch.indexed,
            batch.removed,
            batch.pending_recheck
        ),
        ("scanning", 10, 8, Some(2))
    );
    assert_eq!(f.remote.lock().unwrap().calls, 14);
    let done = f.step().await;
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", 8, 10)
    );
    assert_eq!(f.count_revisions().await, 19);
    let objects = f.remote.lock().unwrap();
    assert_eq!(objects.calls, 16);
    assert_eq!(objects.pages, [4, 0]);
    assert_eq!(objects.downloads, [104, 105, 106, 107]);
    let mut checks = objects.probes.clone();
    checks.sort_unstable();
    assert_eq!(checks, (108..118).collect::<Vec<_>>());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn verify_gcs_generations_then_reconcile_only_confirmed_nontext_keys(pool: sqlx::PgPool) {
    exercise(pool, GOOGLE).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn verify_azure_etags_then_reconcile_only_confirmed_directories(pool: sqlx::PgPool) {
    exercise(pool, "azure.datalake").await;
}
