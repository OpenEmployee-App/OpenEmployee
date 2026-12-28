use super::*;
use openemployee_domain::calculation::{Formula, Operand, Operator, Step};
use openemployee_store::{
    Human, Keyring, SyncStatus,
    calculation::{Selection, Specification},
};
use tokio::sync::Notify;

const TOKEN: &str = "testrail:verify-departures:v1";
const KEEP: &str = "A-lock";
const FIRST: &str = "B01";
const LAST: &str = "B10";

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Full,
    PersonalLoss,
    FolderDenied,
    Masked,
    NoDownload,
    HeldRead,
    MissingTail,
    ThrottleTail,
    Moved,
}

struct Mirror {
    phase: Mutex<Phase>,
    checks: Mutex<Vec<String>>,
    started: Notify,
    resume: Notify,
}

async fn serve(
    State(mirror): State<Arc<Mirror>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    use Phase::*;
    let phase = *mirror.phase.lock().unwrap();
    let token = headers[header::AUTHORIZATION].to_str().unwrap();
    assert!(matches!(
        token,
        "Bearer index" | "Bearer desk" | "Bearer analyst"
    ));
    let index = token == "Bearer index";
    assert_eq!(query["supportsAllDrives"], "true");
    let file = |id: &str| {
        json!({
            "id":id, "name":format!("Lot {id}"), "version":"1",
            "mimeType":"text/plain", "modifiedTime":"2026-12-01T00:00:00Z",
            "parents":["Exports"],"trashed":false,"capabilities":{"canDownload":true}
        })
    };
    if uri.path() == "/drive/v3/files" {
        assert!(index);
        let cursor = query.get("pageToken").map(String::as_str);
        if phase == FolderDenied {
            return StatusCode::FORBIDDEN.into_response();
        }
        if matches!(phase, Full | PersonalLoss | HeldRead) {
            let (ids, next) = match cursor {
                None => (vec![KEEP, FIRST, "B02", "B03"], Some(TOKEN)),
                Some(TOKEN) => (vec!["B04", "B05", "B06", "B07"], Some("final")),
                Some("final") => (vec!["B08", "B09", LAST], None),
                _ => panic!("unexpected Drive cursor"),
            };
            let mut result = json!({"files":ids.into_iter().map(file).collect::<Vec<_>>()});
            if let Some(value) = next {
                result["nextPageToken"] = value.into();
            }
            return Json(result).into_response();
        }
        assert!(cursor.is_none());
        return Json(json!({"files":[file(KEEP)]})).into_response();
    }
    let id = uri.path().strip_prefix("/drive/v3/files/").unwrap();
    if query.contains_key("alt") {
        assert!(!index || id == KEEP || phase == Full);
        return match id {
            KEEP => "10 independent",
            FIRST => "15 reserved",
            LAST => "45 delayed",
            _ => "Other freight",
        }
        .into_response();
    }
    if id == FIRST && token == "Bearer analyst" {
        if phase == PersonalLoss {
            return StatusCode::NOT_FOUND.into_response();
        }
        if phase == HeldRead {
            mirror.started.notify_one();
            mirror.resume.notified().await;
        }
    }
    let mut meta = file(id);
    if index && id != KEEP && phase != Full {
        mirror.checks.lock().unwrap().push(id.to_owned());
        match phase {
            Masked => return StatusCode::NOT_FOUND.into_response(),
            NoDownload => meta["capabilities"]["canDownload"] = false.into(),
            MissingTail if id == LAST => return StatusCode::FORBIDDEN.into_response(),
            ThrottleTail if id == LAST => {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(header::RETRY_AFTER, "180")],
                )
                    .into_response();
            }
            _ if id == LAST => meta["trashed"] = true.into(),
            _ => meta["parents"] = json!(["Archive"]),
        }
    }
    Json(meta).into_response()
}

struct Fixture {
    db: Store,
    key: Arc<Keyring>,
    owner: Human,
    token: String,
    collection: Uuid,
    connection: Uuid,
    mirror: Arc<Mirror>,
    origin: String,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: sqlx::PgPool) -> Self {
        let db = Store::from_pool(pool).await.unwrap();
        let token = db.bootstrap("Freight", "Owner").await.unwrap();
        let owner = db.authenticate(&token).await.unwrap();
        let key = notion_tests::keyring();
        let mirror = Arc::new(Mirror {
            phase: Mutex::new(Phase::Full),
            checks: Mutex::new(Vec::new()),
            started: Notify::new(),
            resume: Notify::new(),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = routes()
            .layer(Extension(CredentialKey(Some(key.clone()))))
            .with_state(db.clone())
            .merge(
                Router::new()
                    .route("/drive/v3/{*path}", get(serve))
                    .with_state(mirror.clone()),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let connection = db
            .register_knowledge_source(
                &owner,
                NewSource {
                    label: "Files".into(),
                    provider: "google.drive".into(),
                    endpoint: format!("{origin}/drive/v3"),
                    index_credential: Some("index".into()),
                },
                Some(&key),
            )
            .await
            .unwrap();
        let collection = db
            .select_source(
                &owner,
                connection,
                SelectSource {
                    label: "Exports".into(),
                    external_id: "Exports".into(),
                    synchronized: true,
                },
            )
            .await
            .unwrap();
        let f = Self {
            db,
            key,
            owner,
            token,
            collection,
            connection,
            mirror,
            origin,
            server,
        };
        for n in 1..=3 {
            let status = f.scan(Phase::Full).await;
            assert_eq!(status.indexed, (4 * n).min(11));
            assert_eq!(status.completed_at.is_some(), n == 3);
        }
        f
    }

    async fn due(&self, phase: Phase) {
        *self.mirror.phase.lock().unwrap() = phase;
        sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
            .bind(self.collection)
            .execute(self.db.postgres())
            .await
            .unwrap();
    }

    async fn scan(&self, phase: Phase) -> SyncStatus {
        self.due(phase).await;
        let fresh = Store::from_pool(self.db.postgres().clone()).await.unwrap();
        assert!(poll(&fresh, &self.key).await.unwrap());
        fresh
            .sync_status(&self.owner, self.collection)
            .await
            .unwrap()
    }

    async fn bind(
        &self,
        actor: &Human,
        principal_id: Uuid,
        credential: &str,
    ) -> Result<Uuid, openemployee_store::Error> {
        self.db
            .bind_source_identity(
                actor,
                self.connection,
                BindSource {
                    principal_id,
                    subject: credential.into(),
                    credential: credential.into(),
                    expires_at: Utc::now() + chrono::Duration::hours(1),
                },
                &self.key,
            )
            .await
    }

    async fn verify(&self, actor: &Human, credential: &str) {
        sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
            .bind(actor.id())
            .execute(self.db.postgres())
            .await
            .unwrap();
        self.bind(actor, actor.id(), credential).await.unwrap();
    }

    fn lookup(&self, token: &str, query: &str) -> reqwest::RequestBuilder {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!(
                "{}/api/v1/knowledge/collections/{}/lookup",
                self.origin, self.collection
            ))
            .bearer_auth(token)
            .json(&json!({"query":query}))
    }

    async fn read(&self, token: &str, query: &str) -> Value {
        self.lookup(token, query)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn search(&self, actor: &Human, query: &str) -> Vec<KnowledgeHit> {
        self.db
            .search_knowledge(
                actor,
                KnowledgeQuery {
                    query: query.into(),
                    collection_id: Some(self.collection),
                    limit: None,
                },
            )
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn masked_drive_item_withdraws_proofs_including_inflight_reads_and_derivatives(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool).await;
    let actor = f.db.add_employee(&f.owner, "Analyst").await.unwrap().id;
    f.db.set_collection_grant(
        &f.owner,
        f.collection,
        1,
        actor,
        Some(CollectionGrant {
            principal_id: actor,
            can_publish: false,
            can_delegate: false,
            expires_at: None,
        }),
    )
    .await
    .unwrap();
    let issued = f.db.employee_session(&f.owner, actor).await.unwrap();
    let reader = f.db.authenticate(&issued).await.unwrap();
    f.verify(&f.owner, "desk").await;
    assert!(f.bind(&reader, actor, "analyst").await.is_err());
    assert!(f.bind(&f.owner, actor, "analyst").await.is_err());
    f.verify(&reader, "analyst").await;
    assert!(f.search(&reader, "reserved").await.is_empty());
    for session in [&f.token, &issued] {
        assert_eq!(f.read(session, "reserved").await[0]["text"], "15 reserved");
    }
    assert_eq!(
        f.read(&f.token, "independent").await[0]["text"],
        "10 independent"
    );
    let keep = f.search(&f.owner, "independent").await[0].citation_id;
    let hidden = f.search(&f.owner, "reserved").await[0].citation_id;
    let review =
        f.db.preview_calculation(
            &f.owner,
            Uuid::new_v4(),
            Specification {
                inputs: vec![
                    Selection {
                        citation_id: keep,
                        offset: 0,
                    },
                    Selection {
                        citation_id: hidden,
                        offset: 0,
                    },
                ],
                manifests: vec![],
                output_unit: None,
                column_rows: vec![],
                formula: Formula {
                    places: 0,
                    steps: vec![Step {
                        operator: Operator::Sum,
                        arguments: vec![Operand::Input(0), Operand::Input(1)],
                    }],
                },
            },
        )
        .await
        .unwrap();
    f.db.approve_calculation(&f.owner, review.id, &review.digest)
        .await
        .unwrap();
    *f.mirror.phase.lock().unwrap() = Phase::PersonalLoss;
    assert_eq!(f.read(&issued, "reserved").await, json!([]));
    assert!(f.db.checked_citation(&reader, hidden).await.is_err());
    assert!(f.db.calculation_proof(&f.owner, review.id).await.is_ok());

    // A successful reply from before the scanner observed the 404 must
    // not renew a pending read, even if the revision is unchanged.
    *f.mirror.phase.lock().unwrap() = Phase::HeldRead;
    let inflight = tokio::spawn(f.lookup(&issued, "reserved").send());
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        f.mirror.started.notified(),
    )
    .await
    .unwrap();
    let missing = f.scan(Phase::Masked).await;
    assert_eq!(
        (missing.state.as_str(), missing.indexed, missing.removed),
        ("missing", 11, 0)
    );
    f.mirror.resume.notify_one();
    let response: Value = inflight
        .await
        .unwrap()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(response, json!([]));
    for user in [&reader, &f.owner] {
        assert!(f.search(user, "reserved").await.is_empty());
        assert!(f.db.checked_citation(user, hidden).await.is_err());
    }
    assert!(f.db.calculation_proof(&f.owner, review.id).await.is_err());
    assert!(f.db.checked_citation(&f.owner, keep).await.is_ok());
    assert_eq!(f.search(&f.owner, "independent").await.len(), 1);
    // A new, independently authorized reader can prove access again.
    assert_eq!(f.read(&issued, "reserved").await[0]["text"], "15 reserved");
    assert!(f.db.checked_citation(&reader, hidden).await.is_ok());
    assert!(f.db.checked_citation(&f.owner, hidden).await.is_err());
    assert_eq!(f.scan(Phase::NoDownload).await.state, "denied");
    assert!(f.db.checked_citation(&reader, hidden).await.is_err());
    assert!(f.db.checked_citation(&f.owner, keep).await.is_ok());
    let denied = f.scan(Phase::FolderDenied).await;
    assert_eq!(
        (denied.state.as_str(), denied.indexed, denied.removed),
        ("denied", 11, 0)
    );
    assert!(f.db.checked_citation(&f.owner, keep).await.is_err());
    assert!(f.search(&f.owner, "independent").await.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn drive_verifies_omissions_in_batches_and_fences_late_metadata(pool: sqlx::PgPool) {
    use Phase::*;
    let f = Fixture::new(pool).await;
    f.verify(&f.owner, "desk").await;
    assert_eq!(f.read(&f.token, "delayed").await[0]["text"], "45 delayed");
    let prior = f.db.sync_status(&f.owner, f.collection).await.unwrap();
    let batch = f.scan(Moved).await;
    assert_eq!(
        (batch.state.as_str(), batch.pages, batch.removed),
        ("scanning", 1, 8)
    );
    assert_eq!(batch.pending_recheck, Some(2));
    assert_eq!(batch.completed_at, prior.completed_at);
    assert!(f.search(&f.owner, "delayed").await.is_empty());
    assert_eq!(f.mirror.checks.lock().unwrap().len(), 8);
    let blocked = f.scan(MissingTail).await;
    assert_eq!(
        (blocked.state.as_str(), blocked.pages, blocked.removed),
        ("denied", 1, 8)
    );
    assert_eq!(blocked.completed_at, prior.completed_at);
    let limited = f.scan(ThrottleTail).await;
    assert_eq!(
        (limited.state.as_str(), limited.pages, limited.removed),
        ("throttled", 1, 8)
    );
    assert!(limited.due_at > Utc::now() + chrono::Duration::seconds(150));
    assert!(!poll(&f.db, &f.key).await.unwrap());

    f.due(Moved).await;
    let mut old = f.db.claim_scan().await.unwrap().unwrap();
    let tail = old.checked_departure_page(&f.db, &f.key).await.unwrap();
    assert!(tail.items.is_empty() && tail.next.is_none());
    sqlx::query(
        "UPDATE knowledge_sync SET lease_until=now()-interval '1 second' WHERE collection_id=$1",
    )
    .bind(f.collection)
    .execute(f.db.postgres())
    .await
    .unwrap();
    let saved = f.scan(Moved).await;
    assert_eq!(
        (saved.state.as_str(), saved.indexed, saved.removed),
        ("current", 1, 10)
    );
    assert_ne!(saved.completed_at, prior.completed_at);
    assert!(f.db.finish_scan(&old, &f.key, vec![], None).await.is_err());
    assert!(f.db.fail_scan(&old, "denied", None).await.is_err());
    let counts = f.mirror.checks.lock().unwrap().clone();
    assert_eq!(counts.len(), 16);
    assert!(
        counts[8..]
            .chunks_exact(2)
            .all(|pair| pair == ["B09", LAST])
    );
    for _ in 0..3 {
        f.scan(Full).await;
    }
    assert!(f.search(&f.owner, "delayed").await.is_empty());
    assert_eq!(f.read(&f.token, "delayed").await[0]["text"], "45 delayed");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM knowledge_revisions")
            .fetch_one(f.db.postgres())
            .await
            .unwrap(),
        11
    );
}
