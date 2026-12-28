use super::*;
use openemployee_connectors::Collection;
use std::sync::Mutex;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Candidates {
    items: Vec<Collection>,
    next: Option<String>,
}

#[derive(Clone)]
struct Site {
    pool: sqlx::PgPool,
    reads: Arc<Mutex<Vec<&'static str>>>,
    searches: Arc<AtomicUsize>,
    mode: Arc<AtomicUsize>,
}

fn page(id: &str) -> Value {
    json!({"object":"page","id":id,"in_trash":false,"last_edited_time":EDIT,
        "properties":{"title":{"type":"title","title":[{"plain_text":"Cutover policy"}]},
        "private":{"type":"rich_text","rich_text":[{"plain_text":"Private instructions"}]}}})
}

async fn find(
    State(site): State<Site>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    assert_eq!(headers[header::AUTHORIZATION], "Bearer owner-fixture");
    assert_eq!(headers["notion-version"], "2026-12-01");
    site.searches.fetch_add(1, Ordering::SeqCst);
    let mut expected =
        json!({"query":"policy","page_size":50,"filter":{"property":"object","value":"page"}});
    if body.get("start_cursor").is_some() {
        expected["start_cursor"] = json!("private+/cursor");
        assert_eq!(body, expected);
        Json(json!({"object":"list","results":[page(SECTION)],"next_cursor":null,"has_more":false}))
    } else {
        assert_eq!(body, expected);
        Json(
            json!({"object":"list","results":[page(PAGE)],"next_cursor":"private+/cursor","has_more":true}),
        )
    }
}

async fn check(
    State(site): State<Site>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
) -> Response {
    assert_eq!(headers["notion-version"], "2026-12-01");
    assert_eq!(uri.query(), Some("filter_properties=title"));
    let mode = site.mode.load(Ordering::SeqCst);
    let index = headers[header::AUTHORIZATION] == "Bearer index-fixture";
    if !index {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer owner-fixture");
    }
    site.reads
        .lock()
        .unwrap()
        .push(if index { "index" } else { "owner" });
    if mode == 1 && !index || mode == 2 && index {
        return StatusCode::NOT_FOUND.into_response();
    }
    if mode == 3 && index {
        sqlx::query(
            "UPDATE knowledge_identities SET revoked_at=clock_timestamp() WHERE revoked_at IS NULL",
        )
        .execute(&site.pool)
        .await
        .unwrap();
    }
    Json(page(&id)).into_response()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn picker_paginates_then_rechecks_owner_and_index_before_creating_an_exact_scope(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let key = keyring();
    let admin_token = store.bootstrap("Example", "Owner").await.unwrap();
    let owner = store.authenticate(&admin_token).await.unwrap();
    let verified = store.recovery_session(owner.id()).await.unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE digest=$1")
        .bind({
            use sha2::Digest;
            sha2::Sha256::digest(verified.as_bytes()).to_vec()
        })
        .execute(&pool)
        .await
        .unwrap();
    let site = Site {
        pool: pool.clone(),
        reads: Default::default(),
        searches: Default::default(),
        mode: Default::default(),
    };
    let upstream = Router::new()
        .route("/v1/search", post(find))
        .route("/v1/pages/{id}", get(check))
        .with_state(site.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let app = routes()
        .layer(Extension(CredentialKey(Some(key.clone()))))
        .with_state(store.clone())
        .merge(upstream);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let source = store
        .register_knowledge_source(
            &owner,
            NewSource {
                label: "Notion".into(),
                provider: "notion".into(),
                endpoint: format!("{root}/v1"),
                index_credential: Some("index-fixture".into()),
            },
            Some(&key),
        )
        .await
        .unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let send = |session: &str, route: &str, body: Value| {
        http.post(format!("{root}/api/v1/knowledge/sources/{source}/{route}"))
            .bearer_auth(session)
            .json(&body)
            .send()
    };
    let bind = || {
        send(
            &verified,
            "bind",
            json!({"principal_id":owner.id(),"credential":"owner-fixture","subject":"owner",
        "expires_at":Utc::now()+chrono::Duration::hours(1)}),
        )
    };
    let input = |query: &str, cursor: Option<&str>| json!({"operation":"discover","query":query,"cursor":cursor});
    assert_eq!(
        send(&verified, "fetch", input("policy", None))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    bind().await.unwrap().error_for_status().unwrap();
    assert_eq!(
        send(&admin_token, "fetch", input("policy", None))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(site.searches.load(Ordering::SeqCst), 0);
    let first = send(&verified, "fetch", input("policy", None))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let body = first.text().await.unwrap();
    assert!(!body.contains("private+/cursor") && !body.contains("Private instructions"));
    let first: Candidates = serde_json::from_str(&body).unwrap();
    assert_eq!(first.items[0].id, PAGE);
    let cursor = first.next.unwrap();
    assert_eq!(
        send(&verified, "fetch", input("other", Some(&cursor)))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let second: Candidates = send(&verified, "fetch", input("policy", Some(&cursor)))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(second.items[0].id, SECTION);
    assert_eq!(second.items[0].name, "Cutover policy");
    assert_eq!(second.next, None);
    assert_eq!(site.searches.load(Ordering::SeqCst), 2);
    let select = |session: &str, sync: bool, page: &str| {
        send(
            session,
            "select",
            json!({"external_id":page,"label":"Finance","synchronized":sync}),
        )
    };
    let untouched = || {
        sqlx::query_scalar::<_,bool>(
        "SELECT NOT EXISTS(SELECT 1 FROM knowledge_collections)
            AND NOT EXISTS(SELECT 1 FROM knowledge_members) AND NOT EXISTS(SELECT 1 FROM knowledge_sync)").fetch_one(&pool)
    };
    assert!(untouched().await.unwrap());
    assert!(
        store
            .select_source(
                &owner,
                source,
                SelectSource {
                    label: "Finance".into(),
                    external_id: PAGE.into(),
                    synchronized: true
                }
            )
            .await
            .is_err()
    );
    assert_eq!(
        select(&admin_token, true, PAGE).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        select(&verified, true, "not-a-page")
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert!(site.reads.lock().unwrap().is_empty());
    for mode in 1..=3 {
        site.mode.store(mode, Ordering::SeqCst);
        let res = select(&verified, true, PAGE).await.unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{mode}");
        let expected = if mode == 1 {
            vec!["owner"]
        } else {
            vec!["owner", "index"]
        };
        assert_eq!(std::mem::take(&mut *site.reads.lock().unwrap()), expected);
        assert!(untouched().await.unwrap());
    }
    // The reader changed while the index account was answering. After a
    // replacement, its old cursor is invalid even on this same connection.
    bind().await.unwrap().error_for_status().unwrap();
    assert_eq!(
        send(&verified, "fetch", input("policy", Some(&cursor)))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(site.searches.load(Ordering::SeqCst), 2);
    site.mode.store(0, Ordering::SeqCst);
    let sync = select(&verified, true, &PAGE.replace('-', ""))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let sync = sync.json::<Value>().await.unwrap();
    let sync: Uuid = serde_json::from_value(sync["id"].clone()).unwrap();
    select(&verified, false, SECTION)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(*site.reads.lock().unwrap(), ["owner", "index", "owner"]);
    let rows: Vec<(String,Uuid,bool)>=sqlx::query_as(
        "SELECT c.external_id,m.principal_id,q.collection_id IS NOT NULL FROM knowledge_collections c
         JOIN knowledge_members m ON m.collection_id=c.id LEFT JOIN knowledge_sync q ON q.collection_id=c.id
         ORDER BY c.external_id")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(
        rows,
        [
            (PAGE.to_owned(), owner.id(), true),
            (SECTION.to_owned(), owner.id(), false)
        ]
    );
    assert_eq!(store.sync_status(&owner, sync).await.unwrap().pages, 0);
    server.abort();
}
