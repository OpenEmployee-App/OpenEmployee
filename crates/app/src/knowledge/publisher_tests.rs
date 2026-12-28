use super::*;
mod bounded;
mod meetings;
use axum::extract::OriginalUri;
use base64::{Engine, engine::general_purpose::STANDARD};
use openemployee_store::{Human, Keyring, NewSource, SelectSource, SyncStatus};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    GitBook,
    Document360,
    Slab,
}
use Source::*;

struct Reply {
    path: String,
    request: Option<Value>,
    body: Value,
}
fn get_reply(path: impl Into<String>, body: Value) -> Reply {
    Reply {
        path: path.into(),
        request: None,
        body,
    }
}
fn graph(query: &str, variables: Value, data: Value) -> Reply {
    Reply {
        path: "/graphql".into(),
        request: Some(json!({"query":query,"variables":variables})),
        body: json!({"data":data}),
    }
}

type Queue = Arc<Mutex<VecDeque<Reply>>>;
async fn serve(
    State((provider, calls)): State<(&'static str, Queue)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    method: axum::http::Method,
    body: axum::body::Bytes,
) -> Response {
    let mut reply = calls
        .lock()
        .unwrap()
        .pop_front()
        .expect("unplanned publisher call");
    assert_eq!(uri.to_string(), reply.path);
    match provider {
        "document360" => {
            assert_eq!(headers["api_token"], "fixture-index");
            assert!(!headers.contains_key(header::AUTHORIZATION));
        }
        "slab" => assert_eq!(headers[header::AUTHORIZATION], "fixture-index"),
        "highspot" | "gong" => assert_eq!(
            headers[header::AUTHORIZATION],
            format!("Basic {}", STANDARD.encode("client:fixture-index"))
        ),
        _ => assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index"),
    }
    if let Some(expected) = reply.request {
        assert_eq!(method, axum::http::Method::POST);
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
    } else {
        assert_eq!(method, axum::http::Method::GET);
    }
    if provider == "zoom" && reply.body.get("download_url").is_some() {
        reply.body["download_url"] = format!(
            "http://{}/rec/meeting/transcript/download/code",
            headers[header::HOST].to_str().unwrap()
        )
        .into();
    }
    if (provider == "highspot" && reply.path.ends_with("/content"))
        || (provider == "zoom" && reply.path.ends_with("/download/code"))
    {
        reply.body.as_str().unwrap().to_owned().into_response()
    } else {
        Json(reply.body).into_response()
    }
}

struct Fixture {
    store: Store,
    owner: Human,
    key: Arc<Keyring>,
    collection: Uuid,
    queue: Queue,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}
impl Fixture {
    async fn new(pool: sqlx::PgPool, source: Source) -> Self {
        let (provider, scope, path) = match source {
            Document360 => ("document360", "V1|fr", ""),
            GitBook => ("gitbook", "S", "/spaces/S"),
            Slab => ("slab", "O", ""),
        };
        Self::for_source(pool, provider, scope, path).await
    }

    async fn for_source(
        pool: sqlx::PgPool,
        provider: &'static str,
        scope: &str,
        path: &str,
    ) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Reference", "Owner").await.unwrap();
        let owner = store.authenticate(&token).await.unwrap();
        let key = notion_tests::keyring();
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}{path}", socket.local_addr().unwrap());
        let queue = Queue::default();
        let app = Router::new()
            .fallback(get(serve).post(serve))
            .with_state((provider, queue.clone()));
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let connection = store
            .register_knowledge_source(
                &owner,
                NewSource {
                    provider: provider.into(),
                    label: "Guides".into(),
                    endpoint,
                    index_credential: Some(
                        if matches!(provider, "highspot" | "gong") {
                            "client:fixture-index"
                        } else {
                            "fixture-index"
                        }
                        .into(),
                    ),
                },
                Some(&key),
            )
            .await
            .unwrap();
        let collection = store
            .select_source(
                &owner,
                connection,
                SelectSource {
                    external_id: scope.into(),
                    label: "Operations".into(),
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
            queue,
            server,
        }
    }

    async fn step(&self, calls: Vec<Reply>) -> SyncStatus {
        self.queue.lock().unwrap().extend(calls);
        sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
            .bind(self.collection)
            .execute(self.store.postgres())
            .await
            .unwrap();
        let db = Store::from_pool(self.store.postgres().clone())
            .await
            .unwrap();
        assert!(poll(&db, &self.key).await.unwrap());
        let status = db.sync_status(&self.owner, self.collection).await.unwrap();
        assert!(
            self.queue.lock().unwrap().is_empty(),
            "unused responses in {}",
            status.state
        );
        status
    }
}

fn version() -> Reply {
    get_reply(
        "/ProjectVersions",
        json!({"success":true,"data":[{"id":"V1","is_public":true,"is_deprecated":false,"version_code_name":"Guide","language_versions":[{"code":"fr","hidden":false,"site_protection_level":0}]}]}),
    )
}

fn articles(page: usize, count: usize) -> Reply {
    let start = page * 4;
    let rows = (100 + start..100 + count.min(start + 4))
        .map(|n| json!({"id":n.to_string(),"public_version":3,"hidden":false}))
        .collect::<Vec<_>>();
    get_reply(
        format!(
            "/ProjectVersions/V1/articles?lang_code=fr&page={page}&hits_per_page=4&security_visibility=0"
        ),
        json!({"success":true,"data":rows,"pagination":{"page":page,"has_more":count>start+4}}),
    )
}
fn article(n: usize, excluded: bool) -> Reply {
    get_reply(
        format!("/Articles/{n}/fr?is_published=true&is_for_display=false&append_sas_token=false"),
        json!({"success":true,"data":{"id":n.to_string(),"project_version_id":"V1","lang_code":"fr","version_number":3,"public_version":3,"hidden":false,"is_fall_back_content":false,"security_visibility":0,"exclude_from_external_search":excluded,"title":"Guide","content":format!("Renewal{n}")}}),
    )
}

fn space() -> Reply {
    get_reply(
        "/spaces/S",
        json!({"object":"space","id":"S","revision":"R1"}),
    )
}
fn inventory(count: usize, excluded: Option<usize>) -> Reply {
    let mut rows = (100..100 + count)
        .map(|n| json!({"type":"document","id":n.to_string()}))
        .collect::<Vec<_>>();
    if let Some(id) = excluded {
        rows.push(json!({"type":"document","id":id.to_string(),"noIndex":true}));
    }
    get_reply("/spaces/S/content/pages", json!({"pages":rows}))
}
fn book_page(n: usize) -> Reply {
    get_reply(
        format!("/spaces/S/content/page/{n}?format=markdown&dereferenced=false&evaluated=false"),
        json!({"id":n.to_string(),"type":"document","title":"Guide","markdown":format!("Renewal{n}")}),
    )
}

impl Source {
    fn batch(self, page: usize, count: usize) -> Vec<Reply> {
        let ids = 100 + page * 4..100 + count.min((page + 1) * 4);
        match self {
            GitBook => {
                let mut calls = vec![space(), inventory(count, None)];
                calls.extend(ids.map(book_page));
                calls.push(space());
                calls
            }
            Document360 => {
                let mut calls = vec![version(), articles(page, count)];
                if page > 0 {
                    calls.push(articles(page - 1, count));
                }
                calls.extend(ids.map(|id| article(id, false)));
                calls.push(version());
                calls
            }
            Slab => unreachable!(),
        }
    }
    fn confirm(self, n: usize) -> [Reply; 3] {
        match self {
            GitBook => [space(), inventory(8, Some(n)), space()],
            Document360 => [version(), article(n, true), version()],
            Slab => unreachable!(),
        }
    }
}

async fn exclusions(pool: sqlx::PgPool, source: Source) {
    let f = Fixture::new(pool, source).await;
    for page in 0..4 {
        assert_eq!(f.step(source.batch(page, 18)).await.pages, page as i32 + 1);
    }
    let before = f.step(source.batch(4, 18)).await;
    assert_eq!((before.state.as_str(), before.indexed), ("current", 18));
    assert_eq!(f.step(source.batch(0, 8)).await.pages, 1);
    let shifted = match source {
        GitBook => vec![space(), inventory(9, None)],
        Document360 => {
            let mut previous = articles(0, 8);
            previous.body["data"][0]["public_version"] = 4.into();
            vec![version(), articles(1, 8), previous]
        }
        Slab => unreachable!(),
    };
    let reset = f.step(shifted).await;
    assert_eq!(
        (reset.state.as_str(), reset.removed, reset.pages),
        ("cursor_expired", 0, 0)
    );
    assert_eq!(f.step(source.batch(0, 8)).await.pages, 1);
    let mut blocked = source.batch(1, 8);
    let reason = if source == GitBook {
        blocked.extend([space(), inventory(8, None), space()]);
        "missing"
    } else {
        let mut row = article(108, true);
        row.body["data"]["is_fall_back_content"] = true.into();
        blocked.extend([version(), row]);
        "denied"
    };
    let failed = f.step(blocked).await;
    assert_eq!(
        (failed.state.as_str(), failed.indexed, failed.removed),
        (reason, 18, 0)
    );
    assert_eq!(failed.completed_at, before.completed_at);
    let (limit, cap) = if source == GitBook { (5, 22) } else { (4, 20) };
    for offset in (0..10).step_by(limit) {
        let mut calls = if offset == 0 {
            source.batch(1, 8)
        } else {
            vec![]
        };
        let end = (offset + limit).min(10);
        calls.extend((108 + offset..108 + end).flat_map(|id| source.confirm(id)));
        if offset == 0 {
            assert_eq!(calls.len(), cap);
        }
        let progress = f.step(calls).await;
        assert_eq!(
            (progress.indexed, progress.removed),
            (18 - end as i64, end as i64)
        );
        if end < 10 {
            assert_eq!(progress.state, "scanning");
            assert_eq!(progress.completed_at, before.completed_at);
        } else {
            assert_eq!(progress.state, "current");
        }
    }
}
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn gitbook_verifies_excluded_documents_against_a_stable_inventory(pool: sqlx::PgPool) {
    exclusions(pool, GitBook).await;
}
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn document360_confirms_exact_language_and_exclusion_before_withdrawing(pool: sqlx::PgPool) {
    exclusions(pool, Document360).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn slab_does_not_infer_deletion_from_a_null_post(pool: sqlx::PgPool) {
    let f = Fixture::new(pool, Slab).await;
    let listing = |present: bool| {
        let edges = if present {
            json!([{"node":{"post":{"id":"P","title":"Policy","content":"[{\"insert\":\"Terms\"}]","updatedAt":"2026-12-16T07:30:00Z"}}}])
        } else {
            json!([])
        };
        graph(
            "query Posts($q: String!, $after: String) { organization { id } search(query: $q, types: [POST], first: 25, after: $after) { edges { node { ... on PostSearchResult { post { id title content updatedAt } } } } pageInfo { endCursor hasNextPage } } }",
            json!({"q":"","after":null}),
            json!({"organization":{"id":"O"},"search":{"edges":edges,"pageInfo":{"hasNextPage":false}}}),
        )
    };
    let lookup = |post| {
        graph(
            "query PostScope($id: ID!) { organization { id } post(id: $id) { id } }",
            json!({"id":"P"}),
            json!({"organization":{"id":"O"},"post":post}),
        )
    };
    let before = f.step(vec![listing(true)]).await;
    assert_eq!(before.indexed, 1);
    for (row, reason) in [
        (Value::Null, "missing"),
        (json!({"id":"P"}), "cursor_expired"),
    ] {
        let state = f.step(vec![listing(false), lookup(row)]).await;
        assert_eq!(
            (state.state.as_str(), state.removed, state.indexed),
            (reason, 0, 1)
        );
        assert_eq!(state.completed_at, before.completed_at);
    }
    assert_eq!(f.step(vec![listing(true)]).await.state, "current");
}
