use super::*;
use crate::api::CredentialKey;
use axum::{Extension, extract::OriginalUri};
use base64::{Engine, engine::general_purpose::STANDARD};
use openemployee_store::{BindSource, NewSource, SelectSource};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const INDEX: &str = "index@example.invalid:fixture-index-key";
const READER: &str = "reader@example.invalid:fixture-reader-key";
const SHIFTED: usize = 1;
const TRUNCATED: usize = 2;
const OVERLAP: usize = 3;
const COMPLETE: usize = 4;
const FIRST_PAGE: usize = 5;
const MOVED: usize = 6;
const STABLE: usize = 7;
const THROTTLED: usize = 8;
const REORDERED: usize = 9;
const VERIFY_REFUSED: usize = 10;
const VERIFY_PRIVATE: usize = 11;
const VERIFY_LOST: usize = 12;
const BATCH_THROTTLED: usize = 13;
const MOVE_DURING_PAGE: usize = 14;
const MOVE_DURING_DEPARTURE: usize = 15;
const OTHER_PROJECT: usize = 16;
const SHIFT_DURING_READ: usize = 17;
const DUPLICATE_TAIL: usize = 18;

#[derive(Clone)]
struct TestRail {
    stage: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
    pool: sqlx::PgPool,
}

async fn provider(
    State(TestRail { stage, calls, pool }): State<TestRail>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    calls.fetch_add(1, Ordering::SeqCst);
    let mode = stage.load(Ordering::SeqCst);
    let auth = &headers[header::AUTHORIZATION];
    let personal = auth == &format!("Basic {}", STANDARD.encode(READER));
    if !personal {
        assert_eq!(auth, &format!("Basic {}", STANDARD.encode(INDEX)));
    }
    let mut case = json!({"id":73,"suite_id":33,"title":"Checkout","updated_on":1700000000,
        "custom_steps_separated":[{"content":"Add item"},{"content":"Pay","expected":"Invoice generated"}]});
    if mode == SHIFTED {
        case["custom_steps_separated"][1] = json!({"content":"Pay\nInvoice generated"});
    }
    let item = |id| json!({"id":id,"suite_id":33,"title":"Other case","updated_on":1700000001});
    Json(match uri.query().unwrap() {
        "/api/v2/get_suite/33" => json!({"id":33,"project_id":if mode==OTHER_PROJECT {11}else{10},"is_completed":false}),
        "/api/v2/get_case/1" if mode == STABLE => {
            assert!(!personal);
            json!({"id":1,"suite_id":34,"title":"Moved to a private suite"})
        }
        q if q.starts_with("/api/v2/get_case/") && mode == BATCH_THROTTLED => {
            assert!(!personal);
            return (StatusCode::TOO_MANY_REQUESTS,[(header::RETRY_AFTER,"180")]).into_response();
        }
        q if q.starts_with("/api/v2/get_case/") && mode == COMPLETE && !personal => {
            let id = q.rsplit('/').next().unwrap().parse::<u64>().unwrap();
            assert!((2..=50).contains(&id) || id == 73);
            json!({"id":id,"suite_id":33,"is_deleted":1})
        }
        "/api/v2/get_case/73" => {
            match mode {
                SHIFT_DURING_READ if personal => {
                    stage.store(SHIFTED, Ordering::SeqCst);
                    case
                }
                MOVE_DURING_DEPARTURE if !personal => {
                    stage.store(OTHER_PROJECT, Ordering::SeqCst);
                    json!({"id":73,"suite_id":34})
                }
                VERIFY_REFUSED if !personal => return StatusCode::BAD_REQUEST.into_response(),
                VERIFY_PRIVATE => return StatusCode::FORBIDDEN.into_response(),
                VERIFY_LOST if !personal => {
                    // This must not block behind a transaction held during HTTP.
                    let mut tx = pool.begin().await.unwrap();
                    sqlx::query("SELECT 1 FROM knowledge_sync q
                        JOIN knowledge_collections c ON c.id=q.collection_id
                        JOIN connections k ON k.id=c.connection_id
                        WHERE q.lease_id IS NOT NULL FOR UPDATE OF q,c,k NOWAIT")
                        .fetch_one(&mut *tx).await.unwrap();
                    sqlx::query("UPDATE knowledge_sync SET lease_until=clock_timestamp()-interval '1 second'")
                        .execute(&mut *tx).await.unwrap();
                    tx.commit().await.unwrap();
                    json!({"id":73,"suite_id":34})
                }
                _ => {
                    assert!(personal || mode == REORDERED);
                    case
                }
            }
        }
        "/api/v2/get_cases/10&suite_id=33&limit=50&offset=0" => {
            assert!(!personal);
            match mode {
                TRUNCATED => json!({"offset":0,"limit":50,"size":0,"cases":[],"_links":{}}),
                OVERLAP | FIRST_PAGE => json!({"offset":0,"limit":50,"size":50,
                    "cases":(1..=50).map(item).collect::<Vec<_>>(),"_links":{"next":"/api/v2/get_cases/10&limit=50&offset=50"}}),
                COMPLETE => {
                    json!({"offset":0,"limit":50,"size":1,"cases":[item(1)],"_links":{"next":null}})
                }
                STABLE => json!({"offset":0,"limit":50,"size":50,
                    "cases":(2..=50).map(item).chain([case]).collect::<Vec<_>>(),"_links":{"next":null}}),
                _ => json!({"offset":0,"limit":50,"size":1,"cases":[case],"_links":{"next":null}}),
            }
        }
        "/api/v2/get_cases/10&suite_id=33&limit=50&offset=50" if mode == MOVED => {
            json!({"offset":50,"limit":50,"size":0,"cases":[],"_links":{"next":null}})
        }
        "/api/v2/get_cases/10&suite_id=33&limit=50&offset=49" => {
            assert!(!personal);
            match mode {
                DUPLICATE_TAIL => return ([(header::CONTENT_TYPE, "application/json")],
                    format!(r#"{{"offset":49,"limit":50,"size":1,"cases":[{}],"_links":{{"next":"pending","ne\u0078t":null}}}}"#,item(50))).into_response(),
                MOVE_DURING_PAGE => {
                    stage.store(OTHER_PROJECT, Ordering::SeqCst);
                    json!({"offset":49,"limit":50,"size":3,"cases":[item(50),item(51),case],"_links":{"next":null}})
                }
                OVERLAP => json!({"offset":49,"limit":50,"size":4,"cases":[item(50),item(51),item(49),case],"_links":{"next":null}}),
                MOVED => json!({"offset":49,"limit":50,"size":1,"cases":[case],"_links":{"next":null}}),
                REORDERED | VERIFY_REFUSED | VERIFY_PRIVATE | VERIFY_LOST | MOVE_DURING_DEPARTURE =>
                    json!({"offset":49,"limit":50,"size":1,"cases":[item(50)],"_links":{"next":null}}),
                THROTTLED => return (StatusCode::TOO_MANY_REQUESTS,[(header::RETRY_AFTER,"180")]).into_response(),
                _ => panic!("unexpected continuation"),
            }
        }
        _ => panic!("unexpected TestRail request: {uri}"),
    }).into_response()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn case_evidence_needs_current_step_boundaries_and_a_complete_refresh(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Source owner").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let key = notion_tests::keyring();
    let stage = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = routes()
        .layer(Extension(CredentialKey(Some(key.clone()))))
        .with_state(store.clone())
        .merge(
            Router::new()
                .route("/index.php", get(provider))
                .with_state(TestRail {
                    stage: stage.clone(),
                    calls: calls.clone(),
                    pool: pool.clone(),
                }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let connection = store
        .register_knowledge_source(
            &owner,
            NewSource {
                label: "TestRail".into(),
                provider: "testrail".into(),
                endpoint: base.clone(),
                index_credential: Some(INDEX.into()),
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
                label: "Regression".into(),
                external_id: "10|33".into(),
                synchronized: true,
            },
        )
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(owner.id())
        .execute(&pool)
        .await
        .unwrap();
    store
        .bind_source_identity(
            &owner,
            connection,
            BindSource {
                principal_id: owner.id(),
                subject: "case reader".into(),
                credential: READER.into(),
                expires_at: Utc::now() + chrono::Duration::hours(1),
            },
            &key,
        )
        .await
        .unwrap();
    assert!(poll(&store, &key).await.unwrap());
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let lookup = || {
        http.post(format!(
            "{base}/api/v1/knowledge/collections/{collection}/lookup"
        ))
        .bearer_auth(&token)
        .json(&json!({"query":"pay invoice"}))
        .send()
    };
    let search = || {
        store.search_knowledge(
            &owner,
            KnowledgeQuery {
                query: "invoice".into(),
                collection_id: Some(collection),
                limit: None,
            },
        )
    };
    assert!(search().await.unwrap().is_empty());
    let visible = |response: reqwest::Response| async {
        response
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let snapshot = visible(lookup().await.unwrap()).await;
    assert_eq!(snapshot[0]["text"], "Add item\nPay\nInvoice generated");
    let hits = search().await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].locator, "Case C73 / Step 2 / Expected result");
    assert_eq!(hits[0].excerpt, "Invoice generated");
    let open = || {
        http.get(format!(
            "{base}/api/v1/knowledge/citations/{}",
            hits[0].citation_id
        ))
        .bearer_auth(&token)
        .send()
    };
    assert_eq!(
        visible(open().await.unwrap()).await["excerpt"],
        "Invoice generated"
    );

    // The visible text and upstream timestamp are unchanged. Moving the
    // expected result into an action must still invalidate this citation.
    stage.store(SHIFT_DURING_READ, Ordering::SeqCst);
    let before = calls.load(Ordering::SeqCst);
    assert_eq!(visible(lookup().await.unwrap()).await, json!([]));
    assert_eq!(calls.load(Ordering::SeqCst) - before, 4);
    assert!(search().await.unwrap().is_empty());
    assert_eq!(open().await.unwrap().status(), StatusCode::NOT_FOUND);
    stage.store(0, Ordering::SeqCst);
    assert_eq!(visible(lookup().await.unwrap()).await, snapshot);

    let refresh = |phase| {
        stage.store(phase, Ordering::SeqCst);
        sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
            .bind(collection)
            .execute(&pool)
    };
    refresh(TRUNCATED).await.unwrap();
    assert!(poll(&store, &key).await.unwrap());
    let status = store.sync_status(&owner, collection).await.unwrap();
    assert_eq!(status.state, "malformed");
    assert_eq!(status.indexed, 1);
    assert_eq!(open().await.unwrap().status(), StatusCode::OK);

    // C73 followed C1..C50. C1 moved away while the scan was stopped,
    // so C73 is now at index 49 and a bare offset of 50 returns no rows.
    refresh(FIRST_PAGE).await.unwrap();
    assert!(poll(&store, &key).await.unwrap());
    assert_eq!(
        store.sync_status(&owner, collection).await.unwrap().pages,
        1
    );
    let checkpoint = async || {
        sqlx::query_as::<_, (uuid::Uuid, Option<Vec<u8>>)>(
            "SELECT scan_id,cursor_secret FROM knowledge_sync WHERE collection_id=$1",
        )
        .bind(collection)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let partial = checkpoint().await;
    assert!(partial.1.is_some());
    let resumed = Store::from_pool(pool.clone()).await.unwrap();
    for (phase, expected) in [(MOVE_DURING_PAGE, "denied"), (DUPLICATE_TAIL, "malformed")] {
        refresh(phase).await.unwrap();
        assert!(poll(&resumed, &key).await.unwrap());
        let held = resumed.sync_status(&owner, collection).await.unwrap();
        assert_eq!(held.state, expected);
        assert_eq!(held.indexed, 51);
        assert_eq!(held.completed_at, status.completed_at);
        assert_eq!(checkpoint().await, partial);
    }
    refresh(THROTTLED).await.unwrap();
    assert!(poll(&resumed, &key).await.unwrap());
    let delayed = resumed.sync_status(&owner, collection).await.unwrap();
    assert_eq!(delayed.state, "throttled");
    assert!(delayed.failed_at.is_some());
    assert_eq!(delayed.failed_object_id, None);
    assert!(delayed.due_at > Utc::now() + chrono::Duration::seconds(150));
    assert!(!poll(&store, &key).await.unwrap());
    assert_eq!(checkpoint().await, partial);
    refresh(MOVED).await.unwrap();
    let stale = store.claim_scan().await.unwrap().unwrap();
    sqlx::query(
        "UPDATE knowledge_sync SET lease_until=now()-interval '1 second' WHERE collection_id=$1",
    )
    .bind(collection)
    .execute(&pool)
    .await
    .unwrap();
    assert!(poll(&resumed, &key).await.unwrap());
    let moved = resumed.sync_status(&owner, collection).await.unwrap();
    assert_eq!(moved.indexed, 51, "the offset skipped an existing case");
    assert_eq!(moved.state, "cursor_expired");
    assert_eq!(moved.pages, 0);
    assert_eq!(moved.completed_at, status.completed_at);
    let reset = checkpoint().await;
    assert!(reset.1.is_none() && reset.0 != partial.0);
    assert_eq!(open().await.unwrap().status(), StatusCode::OK);
    refresh(STABLE).await.unwrap();
    assert!(poll(&store, &key).await.unwrap());
    let clean = store.sync_status(&owner, collection).await.unwrap();
    assert_eq!(clean.state, "current");
    assert_eq!(clean.indexed, 50);
    let current = checkpoint().await;
    assert!(store.finish_scan(&stale, &key, vec![], None).await.is_err());
    assert!(
        store
            .fail_scan(&stale, "cursor_expired", None)
            .await
            .is_err()
    );
    assert_eq!(checkpoint().await, current);
    let recovered = resumed.sync_status(&owner, collection).await.unwrap();
    assert_eq!(
        (recovered.failed_at, recovered.failed_object_id),
        (None, None)
    );
    let gone: Vec<String> = sqlx::query_scalar(
        "SELECT external_id FROM knowledge_objects WHERE collection_id=$1 AND removed",
    )
    .bind(collection)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(gone, ["1"]);
    assert_eq!(open().await.unwrap().status(), StatusCode::OK);
    // C73 moves before C50 as another case leaves. The boundary stays
    // unchanged, but looking up C73 still confirms it belongs to the suite.
    refresh(FIRST_PAGE).await.unwrap();
    assert!(poll(&store, &key).await.unwrap());
    let pending = checkpoint().await;
    let local_id: uuid::Uuid = sqlx::query_scalar(
        "SELECT id FROM knowledge_objects WHERE collection_id=$1 AND external_id='73'",
    )
    .bind(collection)
    .fetch_one(&pool)
    .await
    .unwrap();
    for (phase, reason) in [
        (VERIFY_REFUSED, "malformed"),
        (MOVE_DURING_DEPARTURE, "denied"),
        (VERIFY_PRIVATE, "denied"),
    ] {
        refresh(phase).await.unwrap();
        assert!(poll(&resumed, &key).await.unwrap());
        let blocked = resumed.sync_status(&owner, collection).await.unwrap();
        assert_eq!(blocked.state, reason);
        assert_eq!(blocked.failed_object_id, Some(local_id));
        assert!(blocked.failed_at.is_some_and(|at| at < blocked.due_at));
        assert_eq!(blocked.indexed, 51);
        assert_eq!(blocked.completed_at, clean.completed_at);
        assert!(blocked.due_at > Utc::now());
        assert_eq!(checkpoint().await, pending);
    }
    // An indexer's failed check cannot substitute for the reader's own access.
    let before_expiry = store.sync_status(&owner, collection).await.unwrap();
    assert_eq!(visible(lookup().await.unwrap()).await, json!([]));
    assert_eq!(open().await.unwrap().status(), StatusCode::NOT_FOUND);
    refresh(VERIFY_LOST).await.unwrap();
    assert!(poll(&resumed, &key).await.unwrap());
    let lost = resumed.sync_status(&owner, collection).await.unwrap();
    assert!(!lost.active);
    assert_eq!(lost.failed_at, before_expiry.failed_at);
    assert_eq!(lost.failed_object_id, Some(local_id));
    assert_eq!(lost.indexed, 51);
    assert_eq!(lost.completed_at, clean.completed_at);
    assert_eq!(checkpoint().await, pending);
    assert_eq!(visible(lookup().await.unwrap()).await, snapshot);
    refresh(REORDERED).await.unwrap();
    assert!(poll(&resumed, &key).await.unwrap());
    let reordered = resumed.sync_status(&owner, collection).await.unwrap();
    assert_eq!(reordered.indexed, 51, "an unchanged boundary hid C73");
    assert_eq!(reordered.state, "cursor_expired");
    assert_eq!(reordered.completed_at, clean.completed_at);
    assert_eq!(open().await.unwrap().status(), StatusCode::OK);
    refresh(OVERLAP).await.unwrap();
    assert!(poll(&store, &key).await.unwrap());
    let restart = Store::from_pool(pool.clone()).await.unwrap();
    refresh(OVERLAP).await.unwrap();
    assert!(poll(&restart, &key).await.unwrap());
    let status = restart.sync_status(&owner, collection).await.unwrap();
    assert_eq!(status.state, "invalid_page");
    assert_eq!(status.failed_object_id, None);
    assert_eq!(status.pages, 1);
    assert_eq!(status.indexed, 51);
    assert_eq!(open().await.unwrap().status(), StatusCode::OK);
    stage.store(COMPLETE, Ordering::SeqCst);
    restart
        .manage_sync(&owner, collection, status.generation, false, true)
        .await
        .unwrap();
    let budget = openemployee_connectors::manifests()
        .iter()
        .find(|m| m.provider == "testrail")
        .unwrap()
        .max_round_trips;
    assert_eq!(budget, 21);
    for left in [45, 39, 33, 27, 21, 15, 9, 3] {
        refresh(COMPLETE).await.unwrap();
        let fresh = Store::from_pool(pool.clone()).await.unwrap();
        let before = calls.load(Ordering::SeqCst);
        assert!(poll(&fresh, &key).await.unwrap());
        assert_eq!(
            calls.load(Ordering::SeqCst) - before,
            if left == 45 { budget } else { 18 }
        );
        let batch = fresh.sync_status(&owner, collection).await.unwrap();
        assert_eq!(batch.state, "scanning");
        assert_eq!(batch.indexed, left);
        assert_eq!(batch.completed_at, clean.completed_at);
        if left == 45 {
            let saved = checkpoint().await;
            assert!(saved.1.is_some());
            refresh(BATCH_THROTTLED).await.unwrap();
            assert!(poll(&store, &key).await.unwrap());
            let limited = store.sync_status(&owner, collection).await.unwrap();
            assert_eq!(limited.state, "throttled");
            assert_eq!(limited.indexed, left);
            assert!(limited.due_at > Utc::now() + chrono::Duration::seconds(150));
            assert!(!poll(&restart, &key).await.unwrap());
            assert_eq!(checkpoint().await, saved);
        }
    }
    refresh(COMPLETE).await.unwrap();
    let before = calls.load(Ordering::SeqCst);
    assert!(poll(&store, &key).await.unwrap());
    assert_eq!(calls.load(Ordering::SeqCst) - before, 6);
    let status = restart.sync_status(&owner, collection).await.unwrap();
    assert_eq!(status.state, "current");
    assert_eq!(status.indexed, 1);
    assert_eq!((status.failed_at, status.failed_object_id), (None, None));
    assert_eq!(open().await.unwrap().status(), StatusCode::NOT_FOUND);
    server.abort();
}
