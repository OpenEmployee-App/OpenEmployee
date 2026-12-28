use super::*;
use axum::extract::OriginalUri;
use openemployee_store::{Human, Keyring, NewSource, SelectSource, SyncStatus};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Space {
    pages: Vec<u64>,
    omit: Option<u64>,
    header: bool,
    trouble: &'static str,
    checks: Vec<u64>,
    lists: usize,
}

const NEXT: &str = "/wiki/api/v2/spaces/7/pages?cursor=next%2B25&limit=25";

fn page(id: u64) -> Value {
    json!({"id":id.to_string(),"spaceId":"7","status":"current","title":format!("Policy {id}"),
        "body":{"storage":{"value":format!("<p>Renewal rules for desk {id}.</p>")}},
        "version":{"number":2,"createdAt":"2026-11-01T10:00:00Z"}})
}

async fn provider(
    State(space): State<Arc<Mutex<Space>>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let mut space = space.lock().unwrap();
    if uri.path() == "/wiki/api/v2/spaces/7/pages" {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
        assert_eq!(params["body-format"], "storage");
        assert_eq!(params["status"], "current");
        assert_eq!(params["limit"], "25");
        space.lists += 1;
        let start = match params.get("cursor") {
            Some(cursor) => {
                assert_eq!(cursor, "next+25");
                if space.trouble == "expired" {
                    return StatusCode::GONE.into_response();
                }
                25
            }
            None => 0,
        };
        let visible = space
            .pages
            .iter()
            .copied()
            .filter(|id| Some(*id) != space.omit)
            .collect::<Vec<_>>();
        let mut result = json!({"results":visible.iter().skip(start).take(25).copied().map(page).collect::<Vec<_>>()});
        if start + 25 < visible.len() {
            if space.header {
                return (
                    [(header::LINK, format!("<{NEXT}>; rel=\"next\""))],
                    Json(result),
                )
                    .into_response();
            }
            result["_links"] = json!({"next":NEXT});
        }
        return Json(result).into_response();
    }
    let id: u64 = uri
        .path()
        .strip_prefix("/wiki/api/v2/pages/")
        .unwrap()
        .parse()
        .unwrap();
    if params.contains_key("body-format") {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-reader");
        return Json(page(id)).into_response();
    }
    assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
    assert!(params.is_empty());
    space.checks.push(id);
    let mut metadata = json!({"id":id.to_string(),"spaceId":"7","status":"current"});
    match space.trouble {
        "hidden" => return StatusCode::NOT_FOUND.into_response(),
        "denied" => return StatusCode::FORBIDDEN.into_response(),
        "throttle" => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "180")],
            )
                .into_response();
        }
        "wrong" => metadata["id"] = "999".into(),
        "archived" => metadata["status"] = "archived".into(),
        _ if !space.pages.contains(&id) => metadata["spaceId"] = "9".into(),
        _ => {}
    }
    Json(metadata).into_response()
}

struct Fixture {
    store: Store,
    owner: Human,
    key: Arc<Keyring>,
    collection: Uuid,
    source: Uuid,
    endpoint: String,
    space: Arc<Mutex<Space>>,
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
        let space = Arc::new(Mutex::new(Space {
            pages: (100..126).collect(),
            ..Default::default()
        }));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/wiki/api/v2", socket.local_addr().unwrap());
        let app = Router::new()
            .fallback(get(provider))
            .with_state(space.clone());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let source = store
            .register_knowledge_source(
                &owner,
                NewSource {
                    provider: "confluence".into(),
                    label: "Wiki".into(),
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
                    external_id: "7".into(),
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
            space,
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
        assert_eq!((head.state.as_str(), head.indexed), ("scanning", 25));
        let done = self.step().await;
        assert_eq!(
            (done.state.as_str(), done.indexed, done.removed),
            ("current", 26, 0)
        );
        done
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

    async fn prove(&self, id: &str) -> Uuid {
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
            openemployee_connectors::Client::new("confluence", &self.endpoint, "fixture-reader")
                .unwrap();
        let doc = sync::normalize(reader.read_located("7", id).await.unwrap(), "7").unwrap();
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
async fn a_link_header_alone_must_not_end_a_space_listing(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    f.space.lock().unwrap().header = true;
    f.initial().await;
    assert_eq!(f.space.lock().unwrap().lists, 2);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn moving_a_page_behind_the_cursor_cannot_remove_its_live_neighbor(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let prior = f.initial().await;
    assert_eq!(f.step().await.pages, 1);
    f.space.lock().unwrap().pages.remove(0);
    let shifted = f.step().await;
    assert_eq!(
        (shifted.indexed, shifted.removed),
        (26, 0),
        "page 125 is still current in this space"
    );
    assert_eq!(shifted.state, "cursor_expired");
    assert_eq!(shifted.completed_at, prior.completed_at);
    let fixed = f.step().await;
    assert_eq!(
        (fixed.state.as_str(), fixed.indexed, fixed.removed),
        ("current", 25, 1)
    );
    assert_eq!(f.space.lock().unwrap().checks, [125, 100]);
    let retired: Vec<String> = sqlx::query_scalar(
        "SELECT external_id FROM knowledge_objects WHERE collection_id=$1 AND removed",
    )
    .bind(f.collection)
    .fetch_all(f.store.postgres())
    .await
    .unwrap();
    assert_eq!(retired, ["100"]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn ambiguous_page_state_keeps_history_and_withholds_only_the_omission(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let before = f.initial().await;
    f.bind_reader().await;
    let visible = f.prove("100").await;
    let held = f.prove("125").await;
    f.space.lock().unwrap().omit = Some(125);
    for (problem, reason) in [
        ("hidden", "missing"),
        ("denied", "denied"),
        ("wrong", "malformed"),
        ("throttle", "throttled"),
    ] {
        f.space.lock().unwrap().trouble = problem;
        let state = f.step().await;
        assert_eq!(
            (state.state.as_str(), state.indexed, state.removed),
            (reason, 26, 0)
        );
        assert_eq!(state.completed_at, before.completed_at);
        assert!(f.store.checked_citation(&f.owner, held).await.is_err());
        assert!(f.store.checked_citation(&f.owner, visible).await.is_ok());
        if problem == "throttle" {
            assert!(state.due_at > Utc::now() + chrono::Duration::seconds(150));
            let reopened = Store::from_pool(f.store.postgres().clone()).await.unwrap();
            assert!(!poll(&reopened, &f.key).await.unwrap());
        }
    }
    f.space.lock().unwrap().trouble = "archived";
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
    f.space.lock().unwrap().omit = None;
    f.space.lock().unwrap().trouble = "";
    // The expired lease did not commit its archive. The replacement
    // scanner must keep all prior entries while waiting for its tail.
    let resumed = f.step().await;
    assert_eq!(
        (
            resumed.state.as_str(),
            resumed.indexed,
            resumed.pending_recheck
        ),
        ("scanning", 26, Some(1))
    );
    let done = f.step().await;
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", 26, 0)
    );
    let docs = page
        .items
        .into_iter()
        .map(|d| sync::normalize(d, "7").unwrap())
        .collect();
    assert!(f.store.finish_scan(&old, &f.key, docs, None).await.is_err());
    assert!(f.store.fail_scan(&old, "missing", None).await.is_err());
    assert!(f.store.checked_citation(&f.owner, held).await.is_err());
    assert_eq!(f.prove("125").await, held);
    assert_eq!(f.space.lock().unwrap().checks, [125; 5]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expirations_restart_and_large_archive_moves_resume_without_relisting(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let initial = f.initial().await;
    assert_eq!(f.step().await.pages, 1);
    f.space.lock().unwrap().trouble = "expired";
    let reset = f.step().await;
    assert_eq!(
        (reset.state.as_str(), reset.pages, reset.removed),
        ("cursor_expired", 0, 0)
    );
    assert_eq!(reset.completed_at, initial.completed_at);
    {
        let mut space = f.space.lock().unwrap();
        space.trouble = "archived";
        space.pages.truncate(7);
        space.lists = 0;
    }
    for count in [8, 16, 19] {
        let state = f.step().await;
        assert_eq!(state.removed, count);
        assert_eq!(state.indexed, 26 - count);
        assert_eq!(f.space.lock().unwrap().lists, 1);
        if count < 19 {
            assert_eq!(state.state, "scanning");
            assert_eq!(state.pending_recheck, Some(19 - count));
            assert_eq!(state.completed_at, initial.completed_at);
        } else {
            assert_eq!(state.state, "current");
        }
    }
    assert_eq!(
        f.space.lock().unwrap().checks,
        (107..126).collect::<Vec<_>>()
    );
    let revisions: i64 = sqlx::query_scalar("SELECT count(*) FROM knowledge_revisions")
        .fetch_one(f.store.postgres())
        .await
        .unwrap();
    assert_eq!(revisions, 26);
}
