use super::*;
use crate::api::CredentialKey;
use axum::{Extension, extract::OriginalUri};
use openemployee_store::{BindSource, Keyring, NewSource, SelectSource};
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const PAGE: &str = "33000000-0000-4000-8000-000000000001";
const SECTION: &str = "33000000-0000-4000-8000-000000000002";
const NOTE: &str = "33000000-0000-4000-8000-000000000003";
const EDIT: &str = "2026-11-09T12:10:00Z";

mod picker;
mod recovery;
mod withdrawal;

const TRUNCATED: usize = 7;
const RESIZED: usize = 8;
const HEADERS: usize = 9;
const RELABELED: usize = 10;
const DENIED_HEADER: usize = 11;
const SHORT_HEADER: usize = 12;
const MOVE_DURING_HEADER: usize = 13;
const MOVED_ROW: usize = 14;
const HEADING: &str = "33000000-0000-4000-8000-000000000004";

#[test]
fn notion_citation_is_only_an_exact_block_anchor_and_never_an_endpoint() {
    let compact = NOTE.replace('-', "");
    let url = format!("https://www.notion.so/Finance#{compact}");
    assert!(KnowledgeDocument::valid_citation_url(&url, NOTE));
    assert!(!KnowledgeDocument::valid_citation_url(&url, SECTION));
    assert!(openemployee_store::checked_endpoint(&url).is_err());
    for base in [
        "https://www.notion.so.other.invalid/Finance",
        "https://www.notion.so/Finance?token=fixture",
        "https://example@www.notion.so/Finance",
        "https://www.notion.so:8443/Finance",
        "http://www.notion.so/Finance",
    ] {
        assert!(!KnowledgeDocument::valid_citation_url(
            &format!("{base}#{compact}"),
            NOTE
        ));
    }
}

fn provider(pool: sqlx::PgPool, stage: Arc<AtomicUsize>) -> Router {
    Router::new()
        .route("/v1/{*path}", get(notions))
        .with_state((pool, stage))
}

async fn notions(
    State((pool, phase)): State<(sqlx::PgPool, Arc<AtomicUsize>)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    let stage = phase.load(Ordering::SeqCst);
    assert_eq!(headers["notion-version"], "2026-12-01");
    let auth = &headers[header::AUTHORIZATION];
    let personal = auth == "Bearer reader-fixture" || auth == "Bearer worker-fixture";
    if auth == "Bearer owner-fixture" {
        assert_eq!(uri.path(), format!("/v1/pages/{PAGE}"));
    } else if !personal {
        assert_eq!(auth, "Bearer index-fixture");
    }
    let mut group = json!({"id":SECTION,"object":"block","type":"toggle","toggle":{"rich_text":[{"plain_text":"Schedule"}]},
                "parent":{"type":"page_id","page_id":if personal && stage==1 {"elsewhere"}else{PAGE}},
                "last_edited_time":EDIT,"has_children":true,"in_trash":false});
    let mut leaf = json!({"id":NOTE,"object":"block","type":"paragraph","paragraph":{"rich_text":[{"plain_text":"Remittance cutover Friday"}]},
                "parent":{"type":"block_id","block_id":SECTION},"last_edited_time":EDIT,"has_children":false,"in_trash":false});
    if stage >= 4 {
        group["type"] = "table".into();
        group["table"] = json!({"table_width":3});
        leaf["type"] = "table_row".into();
        leaf["table_row"] = if stage == TRUNCATED {
            json!({"cells":[[{"plain_text":"Cutover\tdate"}],[{"plain_text":"Remittance Friday 1200"}]]})
        } else if stage == RESIZED {
            group["table"]["table_width"] = json!(4);
            json!({"cells":[[{"plain_text":"Cutover\tdate"}],[],[],[{"plain_text":"Remittance Friday 1200"}]]})
        } else if personal && stage == 5 {
            json!({"cells":[[{"plain_text":"Cutover"}],[{"plain_text":"date"}],[{"plain_text":"\tRemittance Friday 1200"}]]})
        } else {
            json!({"cells":[[{"plain_text":"Cutover\tdate"}],[],[{"plain_text":"Remittance Friday 1200"}]]})
        };
    }
    let mut table_headers = Value::Null;
    if stage >= HEADERS {
        group["table"]["has_column_header"] = true.into();
        group["table"]["has_row_header"] = true.into();
        table_headers = json!({"object":"block","id":HEADING,"type":"table_row",
            "parent":{"type":"block_id","block_id":SECTION},"in_trash":false,
            "last_edited_time":EDIT,"has_children":false,
            "table_row":{"cells":[[{"plain_text":"Client"}],[],[{"plain_text":"Renewal due"}]]}});
        leaf["table_row"]["cells"] =
            json!([[{"plain_text":"Acme"}],[],[{"plain_text":"Friday 1200"}]]);
        if stage == RELABELED {
            table_headers["table_row"]["cells"][2][0]["plain_text"] = json!("Payment due");
        } else if stage == SHORT_HEADER {
            table_headers["table_row"]["cells"]
                .as_array_mut()
                .unwrap()
                .pop();
        }
    }
    let row = if uri.path() == format!("/v1/pages/{PAGE}") {
        json!({"object":"page","id":PAGE,"properties":{"title":{"type":"title","title":[{"plain_text":"Finance"}]}},
                    "last_edited_time":EDIT, "in_trash":false,"url":"https://www.notion.so/Finance"})
    } else if uri.path() == format!("/v1/blocks/{PAGE}/children") {
        assert!(!personal);
        json!({"object":"list","has_more":false,"next_cursor":null,"results":[
                    {"object":"block","type":"child_page","id":"private","in_trash":false,"has_children":true,
                      "child_page":{"title":"Secret subsidiary"},"parent":{"type":"page_id","page_id":PAGE}},group]})
    } else if stage >= HEADERS && uri.path() == format!("/v1/blocks/{SECTION}/children") {
        if uri.query() == Some("page_size=1") {
            if personal && stage == DENIED_HEADER {
                return StatusCode::NOT_FOUND.into_response();
            }
            if personal && stage == MOVE_DURING_HEADER {
                // Only the target moves. The old table, page and heading
                // can all still be read with the same timestamps.
                phase.store(MOVED_ROW, Ordering::SeqCst);
            }
            json!({"object":"list","has_more":true,"next_cursor":"after-first","results":[table_headers]})
        } else {
            assert!(!personal);
            json!({"object":"list","has_more":false,"next_cursor":null,"results":[table_headers,leaf]})
        }
    } else if uri.path() == format!("/v1/blocks/{SECTION}/children") {
        assert!(!personal);
        json!({"object":"list","has_more":false,"next_cursor":null,"results":[leaf]})
    } else if uri.path() == format!("/v1/blocks/{SECTION}") {
        if (personal && stage == 2) || (auth == "Bearer worker-fixture" && stage == 6) {
            return StatusCode::NOT_FOUND.into_response();
        }
        if personal && stage == 3 {
            sqlx::query("UPDATE knowledge_identities SET revoked_at=clock_timestamp()")
                .execute(&pool)
                .await
                .unwrap();
        }
        group
    } else if uri.path() == format!("/v1/blocks/{NOTE}") {
        assert!(personal);
        if stage == MOVED_ROW {
            leaf["parent"]["block_id"] = "another-table".into();
        }
        leaf
    } else {
        panic!("unexpected Notion request: {uri}")
    };
    Json(row).into_response()
}

pub(super) fn keyring() -> Arc<Keyring> {
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut handle = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    handle.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Arc::new(Keyring::load(&path).unwrap());
    std::fs::remove_file(path).unwrap();
    key
}

async fn select_page(
    pool: &sqlx::PgPool,
    store: &Store,
    admin: &openemployee_store::Human,
    base: &str,
    key: &Keyring,
) -> (Uuid, Uuid) {
    let source = store
        .register_knowledge_source(
            admin,
            NewSource {
                label: "Notion".into(),
                provider: "notion".into(),
                endpoint: format!("{base}/v1"),
                index_credential: Some("index-fixture".into()),
            },
            Some(key),
        )
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(admin.id())
        .execute(pool)
        .await
        .unwrap();
    store
        .bind_source_identity(
            admin,
            source,
            BindSource {
                principal_id: admin.id(),
                subject: "owner".into(),
                credential: "owner-fixture".into(),
                expires_at: Utc::now() + chrono::Duration::hours(1),
            },
            key,
        )
        .await
        .unwrap();
    let collection = store
        .select_notion_page(
            admin,
            source,
            SelectSource {
                label: "Finance".into(),
                external_id: PAGE.into(),
                synchronized: true,
            },
            key,
        )
        .await
        .unwrap();
    (source, collection)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn notion_sync_restarts_then_rechecks_the_readers_current_path(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let key = keyring();
    let state = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = routes()
        .layer(Extension(CredentialKey(Some(key.clone()))))
        .with_state(store.clone())
        .merge(provider(pool.clone(), state.clone()));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (source, collection) = select_page(&pool, &store, &admin, &base, &key).await;
    let reader = store.add_employee(&admin, "Analyst").await.unwrap().id;
    store
        .set_collection_grant(
            &admin,
            collection,
            1,
            reader,
            Some(CollectionGrant {
                principal_id: reader,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    let personal = store.employee_session(&admin, reader).await.unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(reader)
        .execute(&pool)
        .await
        .unwrap();
    store
        .bind_source_identity(
            &store.authenticate(&personal).await.unwrap(),
            source,
            BindSource {
                principal_id: reader,
                subject: "analyst".into(),
                credential: "reader-fixture".into(),
                expires_at: Utc::now() + chrono::Duration::hours(1),
            },
            &key,
        )
        .await
        .unwrap();

    // Seed the previous connector's exact revision of the unchanged note.
    let old = store.claim_scan().await.unwrap().unwrap();
    let legacy = KnowledgeDocument {
        external_id: NOTE.into(),
        source_revision: "2767d9eb451631c2d5cf3ae8098c43fcb8966766a61315969955bd28812e9236".into(),
        title: "Finance".into(),
        authority: openemployee_store::KnowledgeUse::Reference,
        effective_from: None,
        effective_until: None,
        url: Some(format!(
            "https://www.notion.so/Finance#{}",
            NOTE.replace('-', "")
        )),
        records: vec![openemployee_store::KnowledgeRecord {
            locator: "Body".into(),
            text: "Remittance cutover Friday".into(),
        }],
    };
    store
        .finish_scan(&old, &key, vec![legacy], None)
        .await
        .unwrap();
    let due = || {
        sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
            .bind(collection)
            .execute(&pool)
    };
    due().await.unwrap();
    assert!(poll(&store, &key).await.unwrap());
    let pending: bool = sqlx::query_scalar(
        "UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1
        RETURNING state='scanning' AND pages=1 AND cursor_secret IS NOT NULL",
    )
    .bind(collection)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(pending);
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    assert!(poll(&restarted, &key).await.unwrap());
    let keys: Vec<String> = sqlx::query_scalar(
        "SELECT external_id FROM knowledge_objects
         WHERE collection_id=$1 AND NOT removed ORDER BY external_id",
    )
    .bind(collection)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(keys, [SECTION, NOTE]);
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let lookup_query = |query: &str| {
        http.post(format!(
            "{base}/api/v1/knowledge/collections/{collection}/lookup"
        ))
        .bearer_auth(&personal)
        .json(&json!({"query":query}))
        .send()
    };
    let lookup = || lookup_query("remittance");
    let direct = || {
        http.post(format!("{base}/api/v1/knowledge/sources/{source}/fetch"))
            .bearer_auth(&personal)
            .json(&json!({"operation":"read","collection":collection,"item":NOTE}))
            .send()
    };
    let search_query = |session: &str, query: &str| {
        http.post(format!("{base}/api/v1/knowledge/search"))
            .bearer_auth(session)
            .json(&json!({"query":query,"collection_id":collection}))
            .send()
    };
    let search = |session: &str| search_query(session, "remittance");
    let visible = |response: reqwest::Response| async {
        response
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let empty = json!([]);
    assert_eq!(visible(search(&personal).await.unwrap()).await, empty);
    let live = visible(lookup().await.unwrap()).await;
    assert_eq!(live[0]["id"], NOTE);
    let found = visible(search(&personal).await.unwrap()).await;
    assert_eq!(found[0]["external_id"], NOTE);
    assert_eq!(found[0]["revision"], 2);
    assert_eq!(found[0]["locator"], format!("Paragraph {NOTE}"));
    let open = |hit: &Value| {
        http.get(format!(
            "{base}/api/v1/knowledge/citations/{}",
            hit["citation_id"].as_str().unwrap()
        ))
        .bearer_auth(&personal)
        .send()
    };
    assert_eq!(
        visible(open(&found[0]).await.unwrap()).await["excerpt"],
        "Remittance cutover Friday"
    );
    assert!(
        found[0]["url"]
            .as_str()
            .unwrap()
            .ends_with(&NOTE.replace('-', ""))
    );
    assert_eq!(visible(search(&token).await.unwrap()).await, empty);
    assert_eq!(direct().await.unwrap().status(), StatusCode::OK);
    assert_eq!(open(&found[0]).await.unwrap().status(), StatusCode::OK);
    state.store(2, Ordering::SeqCst);
    assert_eq!(direct().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(
        open(&found[0]).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(visible(search(&personal).await.unwrap()).await, empty);
    state.store(0, Ordering::SeqCst);
    assert_eq!(visible(lookup().await.unwrap()).await[0]["id"], NOTE);
    for stage in [1, 2] {
        state.store(stage, Ordering::SeqCst);
        assert_eq!(visible(lookup().await.unwrap()).await, empty);
        assert_eq!(visible(search(&personal).await.unwrap()).await, empty);
        assert_eq!(
            open(&found[0]).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        state.store(0, Ordering::SeqCst);
        assert_eq!(visible(lookup().await.unwrap()).await[0]["id"], NOTE);
    }
    state.store(4, Ordering::SeqCst);
    for _ in 0..2 {
        due().await.unwrap();
        assert!(poll(&restarted, &key).await.unwrap());
    }
    // The former toggle is now a structural table. Its old text
    // may be retired only after the direct read confirms the new kind.
    let pending = restarted.sync_status(&admin, collection).await.unwrap();
    assert_eq!(pending.pending_recheck, Some(1));
    assert_eq!(pending.removed, 0);
    due().await.unwrap();
    assert!(poll(&restarted, &key).await.unwrap());
    let converted = restarted.sync_status(&admin, collection).await.unwrap();
    assert_eq!(converted.state, "current");
    assert_eq!((converted.indexed, converted.removed), (1, 1));
    assert_eq!(visible(search(&personal).await.unwrap()).await, empty);
    let live = visible(lookup_query("cutover friday").await.unwrap()).await;
    assert_eq!(live[0]["text"], "Cutover\tdate\t\tRemittance Friday 1200");
    let row = visible(search(&personal).await.unwrap()).await;
    assert_eq!(row[0]["locator"], format!("Table row {NOTE}, column 3"));
    assert_eq!(row[0]["excerpt"], "Remittance Friday 1200");
    let numbers = |hit: &Value| {
        http.get(format!(
            "{base}/api/v1/knowledge/citations/{}/numbers",
            hit["citation_id"].as_str().unwrap()
        ))
        .bearer_auth(&personal)
        .send()
    };
    let evidence = visible(numbers(&row[0]).await.unwrap()).await;
    let cells = evidence["rows"].as_array().unwrap();
    assert_eq!(cells.len(), 2);
    assert_eq!(
        cells[0]["passage"]["locator"],
        format!("Table row {NOTE}, column 1")
    );
    assert_eq!(cells[0]["numbers"], json!([]));
    assert_eq!(cells[1]["numbers"].as_array().unwrap().len(), 1);
    assert_eq!(
        open(&found[0]).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    state.store(TRUNCATED, Ordering::SeqCst);
    let short = lookup_query("cutover friday").await.unwrap();
    assert_eq!(short.status(), StatusCode::CONFLICT);
    assert!(!short.text().await.unwrap().contains("Friday"));
    assert_eq!(visible(search(&personal).await.unwrap()).await, empty);
    assert_eq!(open(&row[0]).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(
        numbers(&row[0]).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    state.store(4, Ordering::SeqCst);
    assert_eq!(visible(lookup().await.unwrap()).await[0]["id"], NOTE);
    assert_eq!(open(&row[0]).await.unwrap().status(), StatusCode::OK);
    state.store(5, Ordering::SeqCst);
    assert_eq!(
        visible(lookup_query("cutover friday").await.unwrap()).await,
        empty
    );
    assert_eq!(open(&row[0]).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(
        numbers(&row[0]).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let renewal = "Acme renewal Friday";
    let payment = "Acme payment Friday";
    for stage in [HEADERS, RELABELED] {
        state.store(stage, Ordering::SeqCst);
        for _ in 0..2 {
            due().await.unwrap();
            assert!(poll(&restarted, &key).await.unwrap());
        }
        let (query, heading) = if stage == HEADERS {
            (renewal, "Renewal due")
        } else {
            (payment, "Payment due")
        };
        let data = visible(lookup_query(query).await.unwrap()).await;
        assert_eq!(data[0]["text"], "Acme\t\tFriday 1200");
        let hits = visible(search_query(&personal, query).await.unwrap()).await;
        // Search can include partial matches such as the customer-name
        // cell. The fully matching value must rank ahead of those.
        let cell = &hits[0];
        assert_eq!(
            cell["locator"],
            format!(r#"Table row {NOTE}, column 3 / "{heading}" / row "Acme""#)
        );
        assert_eq!(cell["excerpt"], "Friday 1200");
        assert_eq!(
            visible(open(cell).await.unwrap()).await["locator"],
            cell["locator"]
        );
        if stage == HEADERS {
            for (change, status) in [
                (RELABELED, StatusCode::OK),
                (DENIED_HEADER, StatusCode::OK),
                (SHORT_HEADER, StatusCode::CONFLICT),
                (MOVE_DURING_HEADER, StatusCode::OK),
            ] {
                state.store(change, Ordering::SeqCst);
                let result = lookup_query(renewal).await.unwrap();
                assert_eq!(result.status(), status);
                assert!(!result.text().await.unwrap().contains("Friday"));
                assert_eq!(open(cell).await.unwrap().status(), StatusCode::NOT_FOUND);
                assert_eq!(numbers(cell).await.unwrap().status(), StatusCode::NOT_FOUND);
                state.store(HEADERS, Ordering::SeqCst);
                assert_eq!(
                    visible(lookup_query(renewal).await.unwrap()).await[0]["id"],
                    NOTE
                );
                assert_eq!(numbers(cell).await.unwrap().status(), StatusCode::OK);
            }
        } else {
            assert_eq!(visible(lookup_query(renewal).await.unwrap()).await, empty);
            assert!(
                !visible(search_query(&personal, renewal).await.unwrap())
                    .await
                    .to_string()
                    .contains("Renewal due")
            );
        }
    }
    state.store(3, Ordering::SeqCst);
    let response = lookup_query(payment).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(!response.text().await.unwrap().contains("Friday"));
    assert_eq!(visible(search(&personal).await.unwrap()).await, empty);
    server.abort();
}

struct WorkerFixture {
    key: Arc<Keyring>,
    state: Arc<AtomicUsize>,
    server: tokio::task::JoinHandle<()>,
    store: Store,
    admin: openemployee_store::Human,
    seat: Uuid,
    worker: Uuid,
    collection: Uuid,
}

async fn worker_fixture(pool: sqlx::PgPool) -> WorkerFixture {
    use openemployee_store::{ResearchPolicy, ResearchSettings};
    let key = keyring();
    let state = Arc::new(AtomicUsize::new(4));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = provider(pool.clone(), state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, seat) = crate::workspace::tests::workspace_fixture(
        pool.clone(),
        &format!("{base}/model"),
        &["document.read"],
    )
    .await;
    let (source, collection) = select_page(&pool, &store, &admin, &base, &key).await;
    let settings = store.research_settings(&admin, seat).await.unwrap();
    let worker = serde_json::from_value(settings["principal_id"].clone()).unwrap();
    store
        .set_collection_grant(
            &admin,
            collection,
            1,
            worker,
            Some(CollectionGrant {
                principal_id: worker,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    store
        .configure_research(
            &admin,
            seat,
            ResearchSettings {
                revision: 0,
                role_digest: settings["role_digest"].as_str().unwrap().into(),
                policy: Some(ResearchPolicy {
                    collections: [collection].into(),
                    deep: false,
                    longer_brief_replies: false,
                    brief_reply_tokens: None,
                    direct_brief_replies: false,
                    guided_brief_replies: false,
                    review_packet_findings: false,
                    duty: settings["duties"][0]["id"].as_str().unwrap().into(),
                }),
            },
        )
        .await
        .unwrap();
    store
        .bind_source_identity(
            &admin,
            source,
            BindSource {
                principal_id: worker,
                subject: "agent".into(),
                credential: "worker-fixture".into(),
                expires_at: Utc::now() + chrono::Duration::hours(1),
            },
            &key,
        )
        .await
        .unwrap();
    assert!(poll(&store, &key).await.unwrap());
    sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
        .bind(collection)
        .execute(&pool)
        .await
        .unwrap();
    assert!(poll(&store, &key).await.unwrap());
    WorkerFixture {
        key,
        state,
        server,
        store,
        admin,
        seat,
        worker,
        collection,
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn question_evidence_refreshes_one_named_notion_row_with_worker_access(pool: sqlx::PgPool) {
    use openemployee_store::{UpdateSources, worker_sources::Refresh};
    let WorkerFixture {
        store,
        admin,
        seat,
        state,
        key,
        server,
        ..
    } = worker_fixture(pool.clone()).await;
    let question = format!("What did we agree on for row ({NOTE})? Check {NOTE}.");
    let task = store
        .submit(
            &admin,
            seat,
            "Verify",
            json!({"research_brief":{
                "question":question, "fields":["date"]
            }}),
            "row-lookup",
        )
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let matches = store
        .worker_candidates(&lease, Refresh::Initial)
        .await
        .unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].item, NOTE);
    assert!(!matches[0].required);
    let request = format!("「{NOTE}」の受渡日は？");
    let compact = store
        .worker_candidates(
            &lease,
            Refresh::Search {
                query: &request,
                collection: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(compact.len(), 1);
    assert_eq!(compact[0].item, NOTE);
    let mask = |mode| UpdateSources {
        expected_revision: if mode == "redact" { 0 } else { 1 },
        rules: serde_json::from_value(json!([
            {"id":"hide","source":"human.request","literal":NOTE,"mode":mode}
        ]))
        .unwrap(),
    };
    for mode in ["redact", "block"] {
        store
            .set_source_rules(&admin, seat, mask(mode))
            .await
            .unwrap();
        // A previous list must not be usable after rules change.
        assert!(matches!(
            store.begin_worker_read(&lease, &matches[0]).await,
            Err(openemployee_store::Error::Denied)
        ));
        assert!(
            store
                .worker_candidates(&lease, Refresh::Initial)
                .await
                .unwrap()
                .is_empty()
        );
    }
    store
        .set_source_rules(
            &admin,
            seat,
            UpdateSources {
                expected_revision: 2,
                rules: vec![],
            },
        )
        .await
        .unwrap();
    state.store(5, Ordering::SeqCst);
    worker_sources::refresh(&store, &lease, Some(&key), Refresh::Initial)
        .await
        .unwrap();
    assert!(
        store
            .plan_live(&lease)
            .await
            .unwrap()
            .brief_context()
            .unwrap()
            .1
            .is_empty()
    );
    state.store(4, Ordering::SeqCst);
    worker_sources::refresh(&store, &lease, Some(&key), Refresh::Initial)
        .await
        .unwrap();
    let (context, labels) = store
        .plan_live(&lease)
        .await
        .unwrap()
        .brief_context()
        .unwrap();
    assert_eq!(labels.len(), 2);
    assert_eq!(context["searches_remaining"], 3);
    let reads: i64 = sqlx::query_scalar(
        "SELECT sum(upstream_reads)::bigint FROM task_research WHERE task_id=$1",
    )
    .bind(task.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reads, 2);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn notion_worker_rechecks_one_block_for_a_query_spanning_cells(pool: sqlx::PgPool) {
    use openemployee_store::worker_sources::Refresh;
    let WorkerFixture {
        key,
        state,
        server,
        store,
        admin,
        seat,
        worker,
        collection,
    } = worker_fixture(pool.clone()).await;
    store
        .submit(&admin, seat, "Cutover Friday", json!({}), "notion-table")
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let candidates = store
        .worker_candidates(&lease, Refresh::Initial)
        .await
        .unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].item, NOTE);
    worker_sources::refresh(&store, &lease, Some(&key), Refresh::Initial)
        .await
        .unwrap();
    let citations = || {
        sqlx::query_scalar::<_, String>(
            "SELECT locator FROM readable_passages WHERE principal_id=$1 ORDER BY ordinal",
        )
        .bind(worker)
        .fetch_all(&pool)
    };
    assert_eq!(
        citations().await.unwrap(),
        [
            format!("Table row {NOTE}, column 1"),
            format!("Table row {NOTE}, column 3")
        ]
    );
    for stage in [5, 6, TRUNCATED] {
        state.store(stage, Ordering::SeqCst);
        let checked = worker_sources::refresh(&store, &lease, Some(&key), Refresh::Initial).await;
        if stage == TRUNCATED {
            assert!(matches!(
                checked,
                Err(openemployee_store::Error::Conflict("malformed"))
            ));
        } else {
            checked.unwrap();
        }
        assert!(citations().await.unwrap().is_empty());
        state.store(4, Ordering::SeqCst);
        worker_sources::refresh(&store, &lease, Some(&key), Refresh::Initial)
            .await
            .unwrap();
        assert_eq!(citations().await.unwrap().len(), 2);
    }
    state.store(HEADERS, Ordering::SeqCst);
    for _ in 0..2 {
        sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
            .bind(collection)
            .execute(&pool)
            .await
            .unwrap();
        assert!(poll(&store, &key).await.unwrap());
    }
    let query = || Refresh::Search {
        query: "Acme renewal Friday",
        collection: Some(collection),
    };
    let found = store.worker_candidates(&lease, query()).await.unwrap();
    assert_eq!(
        found.len(),
        1,
        "search for a customer, a heading, and a value should find the data row"
    );
    assert_eq!(found[0].item, NOTE);
    worker_sources::refresh(&store, &lease, Some(&key), query())
        .await
        .unwrap();
    assert_eq!(
        citations().await.unwrap(),
        [
            format!(r#"Table row {NOTE}, column 1 / "Client""#),
            format!(r#"Table row {NOTE}, column 3 / "Renewal due" / row "Acme""#),
        ]
    );
    state.store(MOVE_DURING_HEADER, Ordering::SeqCst);
    worker_sources::refresh(&store, &lease, Some(&key), query())
        .await
        .unwrap();
    assert_eq!(state.load(Ordering::SeqCst), MOVED_ROW);
    assert!(citations().await.unwrap().is_empty());
    state.store(HEADERS, Ordering::SeqCst);
    worker_sources::refresh(&store, &lease, Some(&key), query())
        .await
        .unwrap();
    assert_eq!(citations().await.unwrap().len(), 2);
    state.store(DENIED_HEADER, Ordering::SeqCst);
    worker_sources::refresh(&store, &lease, Some(&key), query())
        .await
        .unwrap();
    assert!(citations().await.unwrap().is_empty());
    server.abort();
}
