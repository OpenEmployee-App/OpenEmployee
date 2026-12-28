use super::*;
use axum::extract::OriginalUri;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use openemployee_store::{Human, Keyring, NewSource, SelectSource, SyncStatus};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Bucket {
    current: Vec<u64>,
    omit: Option<u64>,
    revised: bool,
    trouble: &'static str,
    lists: Vec<usize>,
    checks: Vec<u64>,
    downloads: Vec<u64>,
    probes: Vec<u64>,
}

type Shared = Arc<Mutex<Bucket>>;
fn credentials(region: &str, actor: &str) -> String {
    json!({"region":region,"access_key_id":format!("fixture-{actor}"),"secret_access_key":"signed-fixture-only"}).to_string()
}
fn key(n: u64) -> String {
    format!("docs/{n}.txt")
}
fn object_name(k: &str) -> u64 {
    k.strip_prefix("docs/")
        .unwrap()
        .strip_suffix(".txt")
        .unwrap()
        .parse()
        .unwrap()
}
fn tag(id: u64, edited: bool) -> &'static str {
    if id == 100 && edited {
        "\"v2\""
    } else {
        "\"v1\""
    }
}

async fn storage(
    State((region, remote)): State<(&'static str, Shared)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(args): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let mut bucket = remote.lock().unwrap();
    let auth = headers[header::AUTHORIZATION].to_str().unwrap();
    assert!(auth.contains(&format!("/{region}/s3/aws4_request")));
    let personal = auth.starts_with("AWS4-HMAC-SHA256 Credential=fixture-reader/");
    assert!(personal || auth.starts_with("AWS4-HMAC-SHA256 Credential=fixture-index/"));
    if uri.path() == "/demo" {
        assert_eq!(args["list-type"], "2");
        let prefix = args.get("prefix");
        let limit: usize = args["max-keys"].parse().unwrap();
        let start = args
            .get("continuation-token")
            .map(|t| t.strip_prefix("token+/").unwrap().parse().unwrap())
            .unwrap_or(0);
        if let Some(k) = prefix {
            assert_eq!(limit, 1);
            if !personal {
                bucket.checks.push(object_name(k));
            }
            if bucket.trouble == "denied" {
                return StatusCode::FORBIDDEN.into_response();
            }
        } else {
            assert!(!personal);
            assert_eq!(limit, 4);
            bucket.lists.push(start);
            match bucket.trouble {
                "expired"=>return (StatusCode::BAD_REQUEST,"<Error><Code>InvalidArgument</Code><ArgumentName>continuation-token</ArgumentName></Error>").into_response(),
                "denied_list"=>return StatusCode::FORBIDDEN.into_response(),
                _=>{}
            }
        }
        let visible = bucket
            .current
            .iter()
            .copied()
            .filter(|id| match prefix {
                Some(k) => key(*id) == *k,
                None => Some(*id) != bucket.omit,
            })
            .collect::<Vec<_>>();
        let rows=visible.iter().skip(start).take(limit).map(|n|format!(
            "<Contents><Key>{}</Key><LastModified>2026-12-01T10:00:00Z</LastModified><ETag>{}</ETag></Contents>",key(*n),tag(*n,bucket.revised)
        )).collect::<Vec<_>>();
        let more = start + limit < visible.len();
        let next = if more {
            format!(
                "<NextContinuationToken>token+/{}</NextContinuationToken>",
                start + limit
            )
        } else {
            String::new()
        };
        let count = if bucket.trouble == "partial" {
            rows.len() + 1
        } else {
            rows.len()
        };
        let selection = prefix.map(String::as_str).unwrap_or("");
        return format!("<ListBucketResult><Name>demo</Name><Prefix>{selection}</Prefix><IsTruncated>{more}</IsTruncated>{next}<KeyCount>{count}</KeyCount><MaxKeys>{limit}</MaxKeys>{}</ListBucketResult>",rows.concat()).into_response();
    }
    let k = uri.path().strip_prefix("/demo/").unwrap();
    let n = object_name(k);
    if let Some(expected) = headers.get(header::IF_MATCH) {
        let current = tag(n, bucket.revised);
        assert_eq!(expected, current);
        assert!(bucket.current.contains(&n));
        if !personal {
            bucket.downloads.push(n);
        }
        return ([(header::ETAG, current)], format!("Renewal {n} {current}")).into_response();
    }
    assert!(!personal);
    bucket.probes.push(n);
    match bucket.trouble {
        "hidden" => StatusCode::NOT_FOUND.into_response(),
        "exists" => StatusCode::OK.into_response(),
        "wrong" => (
            StatusCode::NOT_FOUND,
            "<Error><Code>NoSuchKey</Code><Key>docs/other.txt</Key></Error>",
        )
            .into_response(),
        "throttle" => (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, "180")],
        )
            .into_response(),
        _ => (
            StatusCode::NOT_FOUND,
            format!(
                "<Error><Code>NoSuchKey</Code><Key>{k}</Key><BucketName>demo</BucketName></Error>"
            ),
        )
            .into_response(),
    }
}
struct Fixture {
    store: Store,
    owner: Human,
    key: Arc<Keyring>,
    collection: Uuid,
    source: Uuid,
    endpoint: String,
    provider: &'static str,
    region: &'static str,
    bucket: Arc<Mutex<Bucket>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: sqlx::PgPool, provider: &'static str, region: &'static str) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Service", "Owner").await.unwrap();
        let owner = store.authenticate(&token).await.unwrap();
        let key = notion_tests::keyring();
        let bucket = Arc::new(Mutex::new(Bucket {
            current: (100..105).collect(),
            ..Default::default()
        }));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/demo", socket.local_addr().unwrap());
        let app = Router::new()
            .fallback(get(storage))
            .with_state((region, bucket.clone()));
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let source = store
            .register_knowledge_source(
                &owner,
                NewSource {
                    provider: provider.into(),
                    label: "Objects".into(),
                    endpoint: endpoint.clone(),
                    index_credential: Some(credentials(region, "index")),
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
            source,
            endpoint,
            provider,
            region,
            bucket,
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
                    credential: credentials(self.region, "reader"),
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
        assert_eq!(item, &URL_SAFE_NO_PAD.encode(key(id.parse().unwrap())));
        let proof = self
            .store
            .begin_source_read(&self.owner, &permit, item, revision)
            .await
            .unwrap();
        let reader = openemployee_connectors::Client::new(
            self.provider,
            &self.endpoint,
            &credentials(self.region, "reader"),
        )
        .unwrap();
        let doc =
            sync::normalize(reader.read_located("demo", item).await.unwrap(), "demo").unwrap();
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

async fn displacement(pool: sqlx::PgPool, provider: &'static str, region: &'static str) {
    let f = Fixture::new(pool, provider, region).await;
    let before = f.initial().await;
    assert_eq!(f.step().await.pages, 1);
    f.bucket.lock().unwrap().current.remove(0);
    let shifted = f.step().await;
    assert_eq!(
        (shifted.state.as_str(), shifted.indexed, shifted.removed),
        ("cursor_expired", 5, 0)
    );
    assert_eq!(shifted.completed_at, before.completed_at);
    let done = f.step().await;
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", 4, 1)
    );
    let bucket = f.bucket.lock().unwrap();
    assert_eq!(bucket.checks, [100]);
    assert_eq!(bucket.probes, [100]);
    assert_eq!(bucket.downloads.len(), 5 + 4 + 4);
}
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn s3_shifted_page_keeps_the_live_key(pool: sqlx::PgPool) {
    displacement(pool, "s3", "us-east-1").await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn r2_shifted_page_keeps_the_live_key(pool: sqlx::PgPool) {
    displacement(pool, "r2", "auto").await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn oci_storage_shifted_page_keeps_the_live_key(pool: sqlx::PgPool) {
    displacement(pool, "oci.storage", "us-ashburn-1").await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn partial_or_rejected_pages_never_download_before_prior_versions_are_checked(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool, "s3", "us-east-1").await;
    let before = f.initial().await;
    for problem in ["expired", "edit"] {
        assert_eq!(f.step().await.pages, 1);
        let downloads = f.bucket.lock().unwrap().downloads.len();
        f.bucket.lock().unwrap().trouble = "partial";
        let failed = f.step().await;
        assert_eq!(
            (failed.state.as_str(), failed.pages, failed.pending_recheck),
            ("malformed", 1, Some(1))
        );
        {
            let mut bucket = f.bucket.lock().unwrap();
            bucket.trouble = problem;
            bucket.revised = problem == "edit";
        }
        let reset = f.step().await;
        assert_eq!(
            (reset.state.as_str(), reset.pages, reset.removed),
            ("cursor_expired", 0, 0)
        );
        assert_eq!(reset.completed_at, before.completed_at);
        assert_eq!(f.bucket.lock().unwrap().downloads.len(), downloads);
        assert_eq!(f.count_revisions().await, 5);
        f.bucket.lock().unwrap().trouble = "";
    }
    f.initial().await;
    assert_eq!(f.count_revisions().await, 6);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_masked_key_cannot_retain_an_old_or_inflight_grant(pool: sqlx::PgPool) {
    let f = Fixture::new(pool, "r2", "auto").await;
    let before = f.initial().await;
    f.bind_reader().await;
    let kept = f.prove("100").await;
    let held = f.prove("104").await;
    f.bucket.lock().unwrap().current.pop();
    for (problem, reason) in [
        ("hidden", "missing"),
        ("wrong", "malformed"),
        ("throttle", "throttled"),
    ] {
        f.bucket.lock().unwrap().trouble = problem;
        let failed = f.step().await;
        assert_eq!(
            (failed.state.as_str(), failed.indexed, failed.removed),
            (reason, 5, 0)
        );
        assert_eq!(failed.completed_at, before.completed_at);
        assert!(f.store.checked_citation(&f.owner, held).await.is_err());
        assert!(f.store.checked_citation(&f.owner, kept).await.is_ok());
        if problem == "throttle" {
            assert!(failed.due_at > Utc::now() + chrono::Duration::seconds(150));
            let db = Store::from_pool(f.store.postgres().clone()).await.unwrap();
            assert!(!poll(&db, &f.key).await.unwrap());
        }
    }
    let (permit, pending, doc) = f.read("103").await;
    f.bucket.lock().unwrap().trouble = "denied";
    assert_eq!(f.step().await.state, "denied");
    assert!(
        !f.store
            .confirm_source_read(&f.owner, &permit, pending, &doc)
            .await
            .unwrap()
    );
    assert!(f.store.checked_citation(&f.owner, kept).await.is_err());
    f.bucket.lock().unwrap().trouble = "exists";
    assert_eq!(f.step().await.state, "cursor_expired");
    {
        let mut bucket = f.bucket.lock().unwrap();
        bucket.current.push(104);
        bucket.trouble = "";
    }
    f.initial().await;
    assert!(f.store.checked_citation(&f.owner, held).await.is_err());
    assert_eq!(f.prove("104").await, held);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn exact_prefix_and_object_evidence_are_rechecked_in_bounded_batches_after_lease_loss(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool, "oci.storage", "us-ashburn-1").await;
    f.bucket.lock().unwrap().current = (100..118).collect();
    for pages in 1..=4 {
        assert_eq!(f.step().await.pages, pages);
    }
    let before = f.step().await;
    assert_eq!(before.indexed, 18);
    f.bucket.lock().unwrap().current.truncate(8);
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
    let restored = {
        let mut bucket = f.bucket.lock().unwrap();
        let restored = bucket.probes[0];
        bucket.current.pop();
        bucket.current.push(restored);
        bucket.probes.clear();
        bucket.checks.clear();
        bucket.downloads.clear();
        bucket.lists.clear();
        restored
    };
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
    assert_eq!(batch.completed_at, before.completed_at);
    {
        let bucket = f.bucket.lock().unwrap();
        assert_eq!(
            bucket.lists.len() + bucket.downloads.len() + bucket.checks.len() + bucket.probes.len(),
            22
        );
    }
    let docs = page
        .items
        .into_iter()
        .map(|row| sync::normalize(row, "demo").unwrap())
        .collect();
    assert!(f.store.finish_scan(&old, &f.key, docs, None).await.is_err());
    assert!(f.store.fail_scan(&old, "denied", None).await.is_err());
    let done = f.step().await;
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", 8, 10)
    );
    let active: bool =
        sqlx::query_scalar("SELECT NOT removed FROM knowledge_objects WHERE external_id=$1")
            .bind(URL_SAFE_NO_PAD.encode(key(restored)))
            .fetch_one(f.store.postgres())
            .await
            .unwrap();
    assert!(active);
    assert_eq!(f.count_revisions().await, 18);
    let bucket = f.bucket.lock().unwrap();
    assert_eq!(bucket.lists, [4, 0]);
    assert_eq!(bucket.downloads.len(), 4);
    assert_eq!(bucket.checks, bucket.probes);
    assert_eq!(bucket.probes.len(), 10);
}
