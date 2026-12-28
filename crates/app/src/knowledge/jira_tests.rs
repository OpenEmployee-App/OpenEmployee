use super::*;
use axum::extract::OriginalUri;
use openemployee_store::{Human, Keyring, NewSource, SelectSource, SyncStatus};
use std::sync::{Arc, Mutex};

const CLOUD: &str = "jira.cloud";
const DC: &str = "jira.data_center";
const REFERENCE: &str = "请查阅「OPS-105」的例外。";

#[derive(Default)]
struct Project {
    issues: Vec<u64>,
    omit: Option<u64>,
    trouble: &'static str,
    checks: Vec<u64>,
    offsets: Vec<usize>,
}

fn issue(id: u64) -> Value {
    let summary = if id == 101 {
        REFERENCE.into()
    } else {
        format!("Renewal rules for desk {id}")
    };
    json!({"id":id.to_string(),"key":format!("OPS-{id}"),"fields":{
        "project":{"id":"7"},"summary":summary,
        "description":null,"updated":"2026-11-01T10:00:00.000+0000"}})
}

type Shared = Arc<Mutex<Project>>;

async fn search(
    State(state): State<Shared>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if headers[header::AUTHORIZATION] == "Bearer fixture-reader" {
        let mut row = issue(105);
        if body["jql"].as_str().unwrap().contains("changed") {
            row["fields"]["summary"] = "Changed upstream".into();
        }
        return Json(json!({"issues":[row], "isLast":true})).into_response();
    }
    assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
    assert_eq!(body["jql"], "project = 7 ORDER BY id ASC");
    assert_eq!(body["maxResults"], 50);
    let mut project = state.lock().unwrap();
    let cloud = uri.path() == "/rest/api/3/search/jql";
    // The server applies a smaller limit than requested.
    let start = if cloud {
        match body.get("nextPageToken") {
            Some(token) => {
                assert_eq!(token, "opaque+10");
                10
            }
            None => 0,
        }
    } else {
        body["startAt"].as_u64().unwrap() as usize
    };
    project.offsets.push(start);
    let visible: Vec<_> = project
        .issues
        .iter()
        .copied()
        .filter(|id| Some(*id) != project.omit)
        .collect();
    let rows: Vec<_> = visible
        .iter()
        .skip(start)
        .take(10)
        .copied()
        .map(issue)
        .collect();
    let mut result = json!({"issues": rows});
    if cloud {
        let done = start + rows.len() >= visible.len();
        result["isLast"] = done.into();
        if !done {
            result["nextPageToken"] = "opaque+10".into();
        }
    } else {
        result["total"] = visible.len().into();
        result["startAt"] = start.into();
        result["maxResults"] = 10.into();
    }
    match project.trouble {
        "expired" if cloud => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"errors":{"nextPageToken":"expired"}})),
            )
                .into_response();
        }
        "expired" => return StatusCode::GONE.into_response(),
        "mixed" => result["warningMessages"] = json!(["incomplete results"]),
        "repeat" => result["issues"] = json!([issue(109)]),
        _ => {}
    }
    Json(result).into_response()
}

async fn read(
    State(state): State<Shared>,
    Path(id): Path<u64>,
    headers: HeaderMap,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Response {
    assert_eq!(params.len(), 1);
    if params["fields"] == "summary,description,updated,project" {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-reader");
        return Json(issue(id)).into_response();
    }
    assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
    assert_eq!(params["fields"], "project");
    let mut project = state.lock().unwrap();
    project.checks.push(id);
    let mut data = json!({"id":id.to_string(),"fields":{"project":{"id":"7"}}});
    match project.trouble {
        "hidden" => return StatusCode::NOT_FOUND.into_response(),
        "denied" => return StatusCode::FORBIDDEN.into_response(),
        "offline" => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        "throttle" => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "180")],
            )
                .into_response();
        }
        "wrong" => data["id"] = "999".into(),
        _ if !project.issues.contains(&id) => data["fields"]["project"]["id"] = "9".into(),
        _ => {}
    }
    Json(data).into_response()
}

struct Fixture {
    store: Store,
    owner: Human,
    token: String,
    key: Arc<Keyring>,
    collection: Uuid,
    source: Uuid,
    provider: &'static str,
    endpoint: String,
    project: Arc<Mutex<Project>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: sqlx::PgPool, provider: &'static str) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Service", "Owner").await.unwrap();
        let owner = store.authenticate(&token).await.unwrap();
        let key = notion_tests::keyring();
        let project = Arc::new(Mutex::new(Project {
            issues: (100..111).collect(),
            ..Default::default()
        }));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", socket.local_addr().unwrap());
        let (list, item) = if provider == CLOUD {
            ("/rest/api/3/search/jql", "/rest/api/3/issue/{id}")
        } else {
            ("/rest/api/2/search", "/rest/api/2/issue/{id}")
        };
        let app = Router::new()
            .route(list, post(search))
            .route(item, get(read))
            .with_state(project.clone());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let source = store
            .register_knowledge_source(
                &owner,
                NewSource {
                    provider: provider.into(),
                    label: "Issues".into(),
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
            token,
            key,
            collection,
            source,
            provider,
            endpoint,
            project,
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
            ("current", 11, 0)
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
            openemployee_connectors::Client::new(self.provider, &self.endpoint, "fixture-reader")
                .unwrap();
        let doc = sync::normalize(reader.read_located("7", id).await.unwrap(), "7").unwrap();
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

async fn keyed_question(pool: sqlx::PgPool, provider: &'static str) {
    let f = Fixture::new(pool, provider).await;
    f.initial().await;
    f.bind_reader().await;
    let note = f.prove("101").await;
    let search = async || {
        f.store
            .search_knowledge(
                &f.owner,
                KnowledgeQuery {
                    query: REFERENCE.into(),
                    collection_id: Some(f.collection),
                    limit: Some(1),
                },
            )
            .await
            .unwrap()
            .remove(0)
    };
    assert_eq!(search().await.citation_id, note);
    let (_, items) = f
        .store
        .source_candidates(&f.owner, f.collection, REFERENCE)
        .await
        .unwrap();
    assert_eq!(items[0].0, "105");
    // A candidate is still private until the reader's Jira check succeeds.
    assert_eq!(search().await.citation_id, note);
    let target = f.prove("105").await;
    let found = search().await;
    assert_eq!(found.citation_id, target);
    assert_eq!(found.locator, "OPS-105");
    assert!(found.precedence.is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn live_search_keeps_the_keyed_issue_proof_only_for_an_unchanged_projection(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool, CLOUD).await;
    f.initial().await;
    f.bind_reader().await;
    let citation = f.prove("105").await;
    let app = routes()
        .layer(axum::Extension(crate::api::CredentialKey(Some(
            f.key.clone(),
        ))))
        .with_state(f.store.clone());
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/api/v1/knowledge/sources/{}/fetch",
        socket.local_addr().unwrap(),
        f.source
    );
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (query, visible) in [("Renewal", true), ("changed", false)] {
        let result: Value = client
            .post(&endpoint)
            .bearer_auth(&f.token)
            .json(&json!({"operation":"search","collection":f.collection,"query":query}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(result["items"][0]["id"], "105");
        assert!(result["items"][0].get("records").is_none());
        assert_eq!(
            f.store.checked_citation(&f.owner, citation).await.is_ok(),
            visible
        );
    }
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn jira_cloud_named_issue_is_not_its_cross_reference(pool: sqlx::PgPool) {
    keyed_question(pool, CLOUD).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn jira_dc_named_issue_is_not_its_cross_reference(pool: sqlx::PgPool) {
    keyed_question(pool, DC).await;
}

async fn page_shift(pool: sqlx::PgPool, provider: &'static str) {
    let f = Fixture::new(pool, provider).await;
    let prior = f.initial().await;
    assert_eq!(f.step().await.pages, 1);
    f.project.lock().unwrap().issues.remove(0);
    let shifted = f.step().await;
    assert_eq!(
        (shifted.indexed, shifted.removed),
        (11, 0),
        "issue 110 is still current in this project"
    );
    assert_eq!(shifted.state, "cursor_expired");
    assert_eq!(shifted.completed_at, prior.completed_at);
    let fixed = f.step().await;
    assert_eq!(
        (fixed.state.as_str(), fixed.indexed, fixed.removed),
        ("current", 10, 1)
    );
    assert_eq!(f.project.lock().unwrap().checks, [110, 100]);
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
async fn cloud_displaced_tail(pool: sqlx::PgPool) {
    page_shift(pool, CLOUD).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn data_center_displaced_tail(pool: sqlx::PgPool) {
    page_shift(pool, DC).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn cloud_omission_suspends_only_the_affected_issue_until_proved_again(pool: sqlx::PgPool) {
    let f = Fixture::new(pool, CLOUD).await;
    let before = f.initial().await;
    f.bind_reader().await;
    let visible = f.prove("100").await;
    let hidden = f.prove("110").await;
    f.project.lock().unwrap().omit = Some(110);
    for (problem, reason) in [
        ("hidden", "missing"),
        ("denied", "denied"),
        ("wrong", "malformed"),
        ("offline", "unavailable"),
        ("throttle", "throttled"),
    ] {
        f.project.lock().unwrap().trouble = problem;
        let state = f.step().await;
        assert_eq!(
            (state.state.as_str(), state.indexed, state.removed),
            (reason, 11, 0)
        );
        assert_eq!(state.completed_at, before.completed_at);
        assert!(f.store.checked_citation(&f.owner, hidden).await.is_err());
        assert!(f.store.checked_citation(&f.owner, visible).await.is_ok());
        if problem == "throttle" {
            assert!(state.due_at > Utc::now() + chrono::Duration::seconds(150));
            let reopened = Store::from_pool(f.store.postgres().clone()).await.unwrap();
            assert!(!poll(&reopened, &f.key).await.unwrap());
        }
    }
    let (permit, pending, doc) = f.read("110").await;
    f.project.lock().unwrap().trouble = "hidden";
    assert_eq!(f.step().await.state, "missing");
    assert!(
        !f.store
            .confirm_source_read(&f.owner, &permit, pending, &doc)
            .await
            .unwrap()
    );
    {
        let mut project = f.project.lock().unwrap();
        project.omit = None;
        project.trouble = "";
    }
    f.initial().await;
    assert!(f.store.checked_citation(&f.owner, hidden).await.is_err());
    assert_eq!(f.prove("110").await, hidden);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn cloud_restarts_on_token_loss_or_a_repeated_issue_but_retries_mixed_pages(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool, CLOUD).await;
    let initial = f.initial().await;
    for problem in ["expired", "repeat"] {
        assert_eq!(f.step().await.pages, 1);
        f.project.lock().unwrap().trouble = "mixed";
        let mixed = f.step().await;
        assert_eq!(
            (mixed.state.as_str(), mixed.pages, mixed.removed),
            ("malformed", 1, 0)
        );
        assert_eq!(mixed.completed_at, initial.completed_at);
        f.project.lock().unwrap().trouble = problem;
        let reset = f.step().await;
        assert_eq!(
            (reset.state.as_str(), reset.pages, reset.removed),
            ("cursor_expired", 0, 0)
        );
        assert_eq!(reset.completed_at, initial.completed_at);
        f.project.lock().unwrap().trouble = "";
    }
    f.initial().await;
    let project = f.project.lock().unwrap();
    assert_eq!(project.offsets, [0, 10, 0, 10, 10, 0, 10, 10, 0, 10]);
    assert!(project.checks.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn data_center_takeover_rechecks_uncommitted_moves_then_resumes_in_batches(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool, DC).await;
    let initial = f.initial().await;
    assert_eq!(f.step().await.pages, 1);
    f.project.lock().unwrap().trouble = "expired";
    let expired = f.step().await;
    assert_eq!(
        (expired.state.as_str(), expired.pages, expired.removed),
        ("cursor_expired", 0, 0)
    );
    {
        let mut project = f.project.lock().unwrap();
        project.trouble = "";
        project.issues.clear();
        project.offsets.clear();
    }
    f.due().await;
    let mut old = f.store.claim_scan().await.unwrap().unwrap();
    let page = old.checked_departure_page(&f.store, &f.key).await.unwrap();
    assert!(page.items.is_empty() && page.next.is_none());
    assert_eq!(
        f.project.lock().unwrap().checks,
        (100..108).collect::<Vec<_>>()
    );
    sqlx::query(
        "UPDATE knowledge_sync SET lease_until=now()-interval '1 second' WHERE collection_id=$1",
    )
    .bind(f.collection)
    .execute(f.store.postgres())
    .await
    .unwrap();
    // This issue returned while the old scanner was down. Its departure
    // proof must not survive the lease that acquired it.
    f.project.lock().unwrap().issues.push(100);
    let batch = f.step().await;
    assert_eq!(
        (
            batch.state.as_str(),
            batch.indexed,
            batch.removed,
            batch.pending_recheck
        ),
        ("scanning", 3, 8, Some(2))
    );
    assert_eq!(batch.completed_at, initial.completed_at);
    assert!(
        f.store
            .finish_scan(&old, &f.key, vec![], None)
            .await
            .is_err()
    );
    assert!(f.store.fail_scan(&old, "denied", None).await.is_err());
    let done = f.step().await;
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", 1, 10)
    );
    let active: Vec<String> =
        sqlx::query_scalar("SELECT external_id FROM knowledge_objects WHERE NOT removed")
            .fetch_all(f.store.postgres())
            .await
            .unwrap();
    assert_eq!(active, ["100"]);
    let revisions: i64 = sqlx::query_scalar("SELECT count(*) FROM knowledge_revisions")
        .fetch_one(f.store.postgres())
        .await
        .unwrap();
    assert_eq!(revisions, 11);
    let project = f.project.lock().unwrap();
    assert_eq!(project.offsets, [0, 0]);
    assert_eq!(
        project.checks,
        (100..108).chain(101..111).collect::<Vec<_>>()
    );
}
