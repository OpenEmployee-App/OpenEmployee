use super::*;
use openemployee_store::{Human, Keyring, NewSource, SelectSource, SyncStatus};
use std::sync::{Arc, Mutex};

const PROVIDER: &str = "linear";
const SCOPE: &str = "20000000-0000-4000-8000-000000000001";
const OTHER: &str = "20000000-0000-4000-8000-000000000002";

fn issue_id(n: u64) -> String {
    format!("10000000-0000-4000-8000-{n:012}")
}

#[derive(Default)]
struct Team {
    current: Vec<u64>,
    omit: Option<u64>,
    trouble: &'static str,
    lists: Vec<usize>,
    checked: Vec<u64>,
    revised: bool,
}

fn issue(n: u64, revised: bool) -> Value {
    let updated = if revised && n == 100 {
        "2026-12-03T09:00:00Z"
    } else {
        "2026-12-02T09:00:00Z"
    };
    json!({"id":issue_id(n),"team":{"id":SCOPE},"archivedAt":null,
        "identifier":format!("OPS-{n}"),"title":format!("Renewal {n}"),
        "description":format!("Renewal {n} {updated}"),"updatedAt":updated,"url":null})
}

async fn graphql(
    State(state): State<Arc<Mutex<Team>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut team = state.lock().unwrap();
    let query = body["query"].as_str().unwrap();
    let args = &body["variables"];
    if query.starts_with("query Issue(") {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-reader");
        let id: Uuid = args["id"].as_str().unwrap().parse().unwrap();
        let row = issue(id.to_string()[24..].parse().unwrap(), team.revised);
        return Json(json!({"data":{"issue":row}})).into_response();
    }
    assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
    if query.starts_with("query Issues(") {
        assert_eq!(args["team"], SCOPE);
        assert_eq!(args["filter"], Value::Null);
        let start = match args["after"].as_str() {
            None => 0,
            Some("after+/25") => 25,
            _ => panic!("wrong cursor"),
        };
        team.lists.push(start);
        let mut rows = team
            .current
            .iter()
            .copied()
            .filter(|id| Some(*id) != team.omit)
            .skip(start)
            .take(25)
            .map(|id| issue(id, team.revised))
            .collect::<Vec<_>>();
        if start > 0 && team.trouble == "overlap" {
            rows = vec![issue(124, false)];
        }
        let more = (start == 0 && team.current.len() - usize::from(team.omit.is_some()) > 25)
            || team.trouble == "repeat";
        let mut data = json!({"data":{"team":{"id":SCOPE,"issues":{"nodes":rows,
            "pageInfo":{"hasNextPage":more,"endCursor":more.then_some("after+/25")}}}}});
        match team.trouble {
            "expired" => return StatusCode::GONE.into_response(),
            "invalid" => {
                return Json(json!({"errors":[{"extensions":{"code":"INVALID_CURSOR"}}]}))
                    .into_response();
            }
            "mixed" => data["errors"] = json!([{"extensions":{"code":"FORBIDDEN"}}]),
            "wrong_team" => data["data"]["team"]["id"] = OTHER.into(),
            _ => {}
        }
        return Json(data).into_response();
    }
    assert_eq!(
        query,
        "query IssueLocation($id: String!) { issue(id: $id) { id archivedAt team { id } } }"
    );
    let id = args["id"].as_str().unwrap();
    let n = id[24..].parse::<u64>().unwrap();
    assert_eq!(id, issue_id(n));
    team.checked.push(n);
    let dest = if team.current.contains(&n) {
        SCOPE
    } else {
        OTHER
    };
    let mut data = json!({"data":{"issue":{"id":id,"archivedAt":null,"team":{"id":dest}}}});
    match team.trouble {
        "denied" => return StatusCode::FORBIDDEN.into_response(),
        "throttle" => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "180")],
            )
                .into_response();
        }
        "masked" => data["data"]["issue"] = Value::Null,
        "partial" => data["errors"] = json!([{"extensions":{"code":"FORBIDDEN"}}]),
        "wrong" => data["data"]["issue"]["id"] = issue_id(999).into(),
        "archive" => {
            data["data"]["issue"]["team"]["id"] = SCOPE.into();
            data["data"]["issue"]["archivedAt"] = "2026-12-04T10:00:00Z".into();
        }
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
    team: Arc<Mutex<Team>>,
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
        let team = Arc::new(Mutex::new(Team {
            current: (100..126).collect(),
            ..Default::default()
        }));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", socket.local_addr().unwrap());
        let app = Router::new()
            .route("/graphql", post(graphql))
            .with_state(team.clone());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let source = store
            .register_knowledge_source(
                &owner,
                NewSource {
                    provider: PROVIDER.into(),
                    label: "Linear".into(),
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
                    external_id: SCOPE.into(),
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
            team,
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
            ("current", 26, 0)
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
        assert_eq!(item, &issue_id(id.parse().unwrap()));
        let proof = self
            .store
            .begin_source_read(&self.owner, &permit, item, revision)
            .await
            .unwrap();
        let reader =
            openemployee_connectors::Client::new(PROVIDER, &self.endpoint, "fixture-reader")
                .unwrap();
        let doc = sync::normalize(reader.read_located(SCOPE, item).await.unwrap(), SCOPE).unwrap();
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
async fn linear_team_key_gets_a_reader_check_before_it_can_rank(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    f.initial().await;
    f.bind_reader().await;
    let query = "¿Quién se encarga de «OPS-105»?";
    let (_, items) = f
        .store
        .source_candidates(&f.owner, f.collection, query)
        .await
        .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].0, issue_id(105));
    let search = async || {
        f.store
            .search_knowledge(
                &f.owner,
                KnowledgeQuery {
                    query: query.into(),
                    collection_id: Some(f.collection),
                    limit: Some(1),
                },
            )
            .await
            .unwrap()
    };
    assert!(search().await.is_empty());
    let citation = f.prove("105").await;
    let hits = search().await;
    assert_eq!(hits[0].citation_id, citation);
    assert_eq!(hits[0].locator, "OPS-105");
    assert_eq!(hits[0].external_id, issue_id(105));
    assert!(hits[0].precedence.is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn linear_does_not_drop_a_live_issue_when_a_terminal_page_misses_it(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let prior = f.initial().await;
    f.team.lock().unwrap().omit = Some(125);
    let missed = f.step().await;
    assert_eq!(
        (missed.indexed, missed.removed),
        (26, 0),
        "the issue still belongs to this team"
    );
    assert_eq!(missed.state, "cursor_expired");
    assert_eq!(missed.completed_at, prior.completed_at);
    {
        let mut team = f.team.lock().unwrap();
        team.current.pop();
        team.omit = None;
    }
    let moved = f.step().await;
    assert_eq!(
        (moved.state.as_str(), moved.indexed, moved.removed),
        ("current", 25, 1)
    );
    assert_eq!(f.team.lock().unwrap().checked, [125, 125]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn linear_restarts_on_rejected_or_edited_pages_without_losing_a_revision(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let prior = f.initial().await;
    for problem in ["expired", "repeat", "invalid", "overlap", "edited"] {
        assert_eq!(f.step().await.pages, 1);
        f.team.lock().unwrap().trouble = "mixed";
        let mixed = f.step().await;
        assert_eq!(
            (mixed.state.as_str(), mixed.pages, mixed.pending_recheck),
            ("denied", 1, Some(1))
        );
        {
            let mut team = f.team.lock().unwrap();
            team.trouble = problem;
            team.revised = problem == "edited";
        }
        let reset = f.step().await;
        assert_eq!(
            (
                reset.state.as_str(),
                reset.pages,
                reset.indexed,
                reset.removed
            ),
            ("cursor_expired", 0, 26, 0)
        );
        assert_eq!(reset.completed_at, prior.completed_at);
        assert_eq!(f.count_revisions().await, 26);
        f.team.lock().unwrap().trouble = "";
    }
    f.initial().await;
    assert_eq!(f.count_revisions().await, 27);
    assert!(f.team.lock().unwrap().checked.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn linear_omissions_invalidate_only_affected_readers_until_team_scope_is_lost(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool).await;
    let prior = f.initial().await;
    f.bind_reader().await;
    let unaffected = f.prove("100").await;
    let held = f.prove("125").await;
    f.team.lock().unwrap().omit = Some(125);
    for (problem, reason) in [
        ("masked", "missing"),
        ("denied", "denied"),
        ("wrong", "malformed"),
        ("partial", "denied"),
        ("throttle", "throttled"),
    ] {
        f.team.lock().unwrap().trouble = problem;
        let state = f.step().await;
        assert_eq!(
            (state.state.as_str(), state.indexed, state.removed),
            (reason, 26, 0),
            "{problem}"
        );
        assert_eq!(state.completed_at, prior.completed_at);
        assert!(f.store.checked_citation(&f.owner, held).await.is_err());
        assert!(f.store.checked_citation(&f.owner, unaffected).await.is_ok());
        if problem == "throttle" {
            assert!(state.due_at > Utc::now() + chrono::Duration::seconds(150));
            let reopened = Store::from_pool(f.store.postgres().clone()).await.unwrap();
            assert!(!poll(&reopened, &f.key).await.unwrap());
        }
    }
    let (permit, pending, doc) = f.read("125").await;
    f.team.lock().unwrap().trouble = "wrong_team";
    assert_eq!(f.step().await.state, "denied");
    assert!(
        f.store
            .checked_citation(&f.owner, unaffected)
            .await
            .is_err()
    );
    assert!(
        !f.store
            .confirm_source_read(&f.owner, &permit, pending, &doc)
            .await
            .unwrap()
    );
    f.team.lock().unwrap().trouble = "archive";
    let done = f.step().await;
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", 25, 1)
    );
    assert!(
        f.store
            .checked_citation(&f.owner, unaffected)
            .await
            .is_err()
    );
    assert_eq!(f.prove("100").await, unaffected);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn linear_rechecks_transfers_after_lease_loss_and_resumes_without_relisting(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool).await;
    f.team.lock().unwrap().current = (100..138).collect();
    assert_eq!(f.step().await.pages, 1);
    let prior = f.step().await;
    assert_eq!(prior.indexed, 38);
    f.team.lock().unwrap().current.truncate(26);
    assert_eq!(f.step().await.pages, 1);
    f.due().await;
    let mut expired = f.store.claim_scan().await.unwrap().unwrap();
    let old = expired
        .checked_departure_page(&f.store, &f.key)
        .await
        .unwrap();
    assert_eq!(
        f.team.lock().unwrap().checked,
        (126..134).collect::<Vec<_>>()
    );
    sqlx::query(
        "UPDATE knowledge_sync SET lease_until=now()-interval '1 second' WHERE collection_id=$1",
    )
    .bind(f.collection)
    .execute(f.store.postgres())
    .await
    .unwrap();
    {
        let mut team = f.team.lock().unwrap();
        team.current.push(126);
        team.lists.clear();
        team.checked.clear();
    }
    let batch = f.step().await;
    assert_eq!(
        (
            batch.state.as_str(),
            batch.indexed,
            batch.removed,
            batch.pending_recheck
        ),
        ("scanning", 30, 8, Some(3))
    );
    assert_eq!(batch.completed_at, prior.completed_at);
    {
        let team = f.team.lock().unwrap();
        assert_eq!(team.lists, [25, 0]);
        assert_eq!(team.checked, (127..135).collect::<Vec<_>>());
    }
    let docs = old
        .items
        .into_iter()
        .map(|row| sync::normalize(row, SCOPE).unwrap())
        .collect();
    assert!(
        f.store
            .finish_scan(&expired, &f.key, docs, None)
            .await
            .is_err()
    );
    assert!(f.store.fail_scan(&expired, "denied", None).await.is_err());
    let done = f.step().await;
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", 27, 11)
    );
    assert_eq!(f.count_revisions().await, 38);
    let gone: Vec<String> = sqlx::query_scalar(
        "SELECT external_id FROM knowledge_objects WHERE removed ORDER BY external_id",
    )
    .fetch_all(f.store.postgres())
    .await
    .unwrap();
    assert_eq!(gone, (127..138).map(issue_id).collect::<Vec<_>>());
    let team = f.team.lock().unwrap();
    assert_eq!(team.lists, [25, 0]);
    assert_eq!(team.checked, (127..138).collect::<Vec<_>>());
}
