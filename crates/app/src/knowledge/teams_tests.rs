use super::*;
use axum::extract::OriginalUri;
use openemployee_store::{Human, Keyring, NewSource, SelectSource, SyncStatus};
use std::sync::{Arc, Mutex};

const SCOPE: &str = "T1|C1";
const PROVIDER: &str = "teams";

#[derive(Default)]
struct Channel {
    current: Vec<u64>,
    omit: Option<u64>,
    trouble: &'static str,
    lists: Vec<usize>,
    checked: Vec<u64>,
    revised: bool,
    lost: bool,
    origin: String,
    calls: usize,
}
type Shared = Arc<Mutex<Channel>>;

fn post_row(id: u64, edited: bool) -> Value {
    let updated = if edited && id == 100 {
        "2026-12-02T10:00:00Z"
    } else {
        "2026-12-01T10:00:00Z"
    };
    json!({"id":id.to_string(),"channelIdentity":{"teamId":"T1","channelId":"C1"},
        "messageType":"message","replyToId":null,"deletedDateTime":null,"lastModifiedDateTime":updated,
        "body":{"contentType":"text","content":format!("Renewal {id} {updated}")}})
}

async fn graph(
    State(state): State<Shared>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let mut channel = state.lock().unwrap();
    channel.calls += 1;
    let reader = headers[header::AUTHORIZATION] == "Bearer fixture-reader";
    if !reader {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
    }
    match uri.path() {
        "/v1.0/me/joinedTeams" => {
            Json(json!({"value":[{"id":"T1","displayName":"Sales"}]})).into_response()
        }
        "/v1.0/teams/T1/channels" => {
            assert_eq!(params["$select"], "id,displayName");
            if channel.lost {
                return Json(json!({"value":[]})).into_response();
            }
            Json(json!({"value":[{"id":"C1","displayName":"Renewals"}]})).into_response()
        }
        "/v1.0/teams/T1/channels/C1/messages" => {
            assert!(!reader);
            assert_eq!(params["$top"], "25");
            let start = match params.get("$skiptoken").map(String::as_str) {
                None => 0,
                Some("skip+/25") => 25,
                _ => panic!("unrecognized query"),
            };
            channel.lists.push(start);
            if channel.trouble == "withdraw" {
                channel.lost = true;
            }
            let visible = channel
                .current
                .iter()
                .copied()
                .filter(|id| Some(*id) != channel.omit)
                .collect::<Vec<_>>();
            let items = visible
                .iter()
                .skip(start)
                .take(25)
                .map(|id| post_row(*id, channel.revised))
                .collect::<Vec<_>>();
            let mut data = json!({"value":items});
            if start + 25 < visible.len() || channel.trouble == "repeat" {
                data["@odata.nextLink"] = format!(
                    "{}/v1.0/teams/T1/channels/C1/messages?$skiptoken=skip%2B%2F25",
                    channel.origin
                )
                .into();
            }
            match channel.trouble {
                "expired" => return StatusCode::GONE.into_response(),
                "mixed" => data["error"] = json!({"code":"ErrorAccessDenied"}),
                "overlap" if start > 0 => data["value"] = json!([post_row(124, false)]),
                _ => {}
            }
            Json(data).into_response()
        }
        path => {
            let id: u64 = path
                .strip_prefix("/v1.0/teams/T1/channels/C1/messages/")
                .unwrap()
                .parse()
                .unwrap();
            if reader {
                assert!(params.is_empty());
                return Json(post_row(id, channel.revised)).into_response();
            }
            assert_eq!(
                params["$select"],
                "id,channelIdentity,messageType,replyToId,deletedDateTime"
            );
            channel.checked.push(id);
            let mut row = post_row(id, false);
            row.as_object_mut().unwrap().remove("body");
            if !channel.current.contains(&id) {
                row["deletedDateTime"] = "2026-12-03T10:00:00Z".into();
            }
            match channel.trouble {
                "missing" => return StatusCode::NOT_FOUND.into_response(),
                "denied" => return StatusCode::FORBIDDEN.into_response(),
                "throttle" => {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(header::RETRY_AFTER, "180")],
                    )
                        .into_response();
                }
                "wrong" => row["id"] = "999".into(),
                "moved" => row["channelIdentity"]["channelId"] = "C2".into(),
                "reply" => row["replyToId"] = "999".into(),
                "malformed" => row["deletedDateTime"] = true.into(),
                "partial" => {
                    row.as_object_mut().unwrap().remove("replyToId");
                }
                "lost_during_check" => channel.lost = true,
                _ => {}
            }
            Json(row).into_response()
        }
    }
}

struct Fixture {
    store: Store,
    owner: Human,
    key: Arc<Keyring>,
    collection: Uuid,
    source: Uuid,
    endpoint: String,
    channel: Arc<Mutex<Channel>>,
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
        let channel = Arc::new(Mutex::new(Channel {
            current: (100..126).collect(),
            ..Default::default()
        }));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1.0", socket.local_addr().unwrap());
        channel.lock().unwrap().origin = format!("http://{}", socket.local_addr().unwrap());
        let app = Router::new()
            .fallback(get(graph))
            .with_state(channel.clone());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let source = store
            .register_knowledge_source(
                &owner,
                NewSource {
                    provider: PROVIDER.into(),
                    label: "Teams".into(),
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
            channel,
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
        assert_eq!(item, id);
        let proof = self
            .store
            .begin_source_read(&self.owner, &permit, item, revision)
            .await
            .unwrap();
        let reader =
            openemployee_connectors::Client::new(PROVIDER, &self.endpoint, "fixture-reader")
                .unwrap();
        let doc = sync::normalize(reader.read_located(SCOPE, id).await.unwrap(), SCOPE).unwrap();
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
async fn a_missing_teams_root_requires_a_current_deletion_before_retirement(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let prior = f.initial().await;
    f.channel.lock().unwrap().omit = Some(125);
    let missed = f.step().await;
    assert_eq!(
        (missed.indexed, missed.removed),
        (26, 0),
        "message 125 is still a root in this channel"
    );
    assert_eq!(missed.state, "cursor_expired");
    assert_eq!(missed.completed_at, prior.completed_at);
    f.channel.lock().unwrap().current.pop();
    let confirmed = f.step().await;
    assert_eq!(
        (
            confirmed.state.as_str(),
            confirmed.indexed,
            confirmed.removed
        ),
        ("current", 25, 1)
    );
    assert_eq!(f.channel.lock().unwrap().checked, [125, 125]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn teams_membership_loss_holds_both_existing_and_inflight_reader_access(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let prior = f.initial().await;
    f.bind_reader().await;
    let held = f.prove("100").await;
    let (permit, pending, doc) = f.read("125").await;
    f.channel.lock().unwrap().trouble = "withdraw";
    let failed = f.step().await;
    assert_eq!(
        (
            failed.state.as_str(),
            failed.pages,
            failed.indexed,
            failed.removed
        ),
        ("denied", 0, 26, 0)
    );
    assert_eq!(failed.completed_at, prior.completed_at);
    assert!(f.store.checked_citation(&f.owner, held).await.is_err());
    assert!(
        !f.store
            .confirm_source_read(&f.owner, &permit, pending, &doc)
            .await
            .unwrap()
    );
    {
        let mut channel = f.channel.lock().unwrap();
        channel.trouble = "";
        channel.lost = false;
    }
    f.initial().await;
    assert!(f.store.checked_citation(&f.owner, held).await.is_err());
    assert_eq!(f.prove("100").await, held);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn teams_rechecks_a_previous_page_after_restart_and_rejects_changed_roots(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool).await;
    let prior = f.initial().await;
    for problem in ["expired", "repeat", "overlap", "edited"] {
        assert_eq!(f.step().await.pages, 1);
        f.channel.lock().unwrap().trouble = "mixed";
        let mixed = f.step().await;
        assert_eq!(
            (mixed.state.as_str(), mixed.pages, mixed.pending_recheck),
            ("malformed", 1, Some(1))
        );
        {
            let mut channel = f.channel.lock().unwrap();
            channel.trouble = problem;
            channel.revised = problem == "edited";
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
        f.channel.lock().unwrap().trouble = "";
    }
    f.initial().await;
    assert_eq!(f.count_revisions().await, 27);
    assert!(f.channel.lock().unwrap().checked.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn teams_refuses_ambiguous_deletions_and_channel_loss_during_confirmation(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool).await;
    let before = f.initial().await;
    f.bind_reader().await;
    let held = f.prove("125").await;
    f.channel.lock().unwrap().current.pop();
    for (problem, reason) in [
        ("missing", "missing"),
        ("denied", "denied"),
        ("wrong", "malformed"),
        ("reply", "malformed"),
        ("moved", "denied"),
        ("malformed", "malformed"),
        ("partial", "malformed"),
        ("throttle", "throttled"),
    ] {
        f.channel.lock().unwrap().trouble = problem;
        let failed = f.step().await;
        assert_eq!(
            (failed.state.as_str(), failed.indexed, failed.removed),
            (reason, 26, 0),
            "{problem}"
        );
        assert_eq!(failed.completed_at, before.completed_at);
        assert!(f.store.checked_citation(&f.owner, held).await.is_err());
        if problem == "throttle" {
            assert!(failed.due_at > Utc::now() + chrono::Duration::seconds(150));
            let reopened = Store::from_pool(f.store.postgres().clone()).await.unwrap();
            assert!(!poll(&reopened, &f.key).await.unwrap());
        }
    }
    let kept = f.prove("100").await;
    f.channel.lock().unwrap().trouble = "lost_during_check";
    let denied = f.step().await;
    assert_eq!((denied.state.as_str(), denied.removed), ("denied", 0));
    assert!(f.store.checked_citation(&f.owner, kept).await.is_err());
    {
        let mut channel = f.channel.lock().unwrap();
        channel.trouble = "";
        channel.lost = false;
    }
    assert_eq!(f.step().await.removed, 1);
    assert!(f.store.checked_citation(&f.owner, kept).await.is_err());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn teams_expired_lease_cannot_commit_deletions_or_replace_a_newer_scan(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    f.channel.lock().unwrap().current = (100..130).collect();
    assert_eq!(f.step().await.pages, 1);
    let prior = f.step().await;
    assert_eq!(prior.indexed, 30);
    f.channel.lock().unwrap().current.truncate(26);
    assert_eq!(f.step().await.pages, 1);
    f.due().await;
    let mut expired = f.store.claim_scan().await.unwrap().unwrap();
    let old = expired
        .checked_departure_page(&f.store, &f.key)
        .await
        .unwrap();
    assert_eq!(f.channel.lock().unwrap().checked, [126, 127]);
    sqlx::query(
        "UPDATE knowledge_sync SET lease_until=now()-interval '1 second' WHERE collection_id=$1",
    )
    .bind(f.collection)
    .execute(f.store.postgres())
    .await
    .unwrap();
    {
        let mut channel = f.channel.lock().unwrap();
        channel.current.push(126);
        channel.calls = 0;
        channel.lists.clear();
    }
    let batch = f.step().await;
    assert_eq!(
        (
            batch.state.as_str(),
            batch.indexed,
            batch.removed,
            batch.pending_recheck
        ),
        ("scanning", 28, 2, Some(1))
    );
    assert_eq!(batch.completed_at, prior.completed_at);
    assert_eq!(f.channel.lock().unwrap().calls, 16);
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
    assert!(f.store.fail_scan(&expired, "expired", None).await.is_err());
    let done = f.step().await;
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", 27, 3)
    );
    assert_eq!(f.count_revisions().await, 30);
    let gone: Vec<String> = sqlx::query_scalar(
        "SELECT external_id FROM knowledge_objects WHERE removed ORDER BY external_id",
    )
    .fetch_all(f.store.postgres())
    .await
    .unwrap();
    assert_eq!(gone, ["127", "128", "129"]);
    let channel = f.channel.lock().unwrap();
    assert_eq!(channel.calls, 21);
    assert_eq!(channel.lists, [25, 0]);
    assert_eq!(channel.checked, [126, 127, 127, 128, 129]);
}
