use super::*;
use crate::api::CredentialKey;
use axum::{Extension, extract::OriginalUri};
use openemployee_store::{BindSource, NewSource, SelectSource};
use std::sync::{Arc, Mutex};

mod omissions;

const CURSOR: &str = "shipments=page+2/partial";
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Listing {
    Original,
    First,
    Throttle,
    Incomplete,
    Contradictory,
    Duplicate,
    Overlap,
    Rejected,
    Repeated,
    Complete,
    Omitted,
    Moving,
    AfterMove,
}

fn file(id: &str, stage: Listing) -> Value {
    let revised = stage == Listing::Overlap && id == "A";
    json!({"id":id,"name":format!("Dispatch {id}"),"mimeType":"text/plain",
        "modifiedTime":"2026-09-15T10:00:00Z","version":if revised {"2"}else{"1"},
        "parents":["Dock"],"trashed":false,"capabilities":{"canDownload":true}})
}

async fn drive(
    State(stage): State<Arc<Mutex<Listing>>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    use Listing::*;
    let stage = *stage.lock().unwrap();
    let personal = headers[header::AUTHORIZATION] == "Bearer drive-reader-fixture";
    if !personal {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer drive-index-fixture");
    }
    assert_eq!(query["supportsAllDrives"], "true");
    if uri.path() == "/drive/v3/files" {
        assert!(!personal);
        assert!(query["q"].starts_with("'Dock' in parents and trashed = false and "));
        let continuation = matches!(stage, Throttle | Incomplete | Overlap | Rejected | Repeated);
        assert_eq!(
            query.get("pageToken").map(String::as_str),
            continuation.then_some(CURSOR)
        );
        let a = file("A", stage);
        let b = file("B", stage);
        return Json(match stage {
            Original | Complete | Moving => json!({"files":[a,b]}),
            First => json!({"files":[a],"nextPageToken":CURSOR}),
            Throttle => {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(header::RETRY_AFTER, "180")],
                )
                    .into_response();
            }
            Incomplete => json!({"files":[],"incompleteSearch":true}),
            Contradictory => json!({"files":[],"error":{"code":503}}),
            Duplicate => json!({"files":[a,a]}),
            Overlap => json!({"files":[file("C",stage),a]}),
            Rejected => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error":{"code":400,"errors":[
                        {"reason":"invalid","locationType":"parameter","location":"pageToken"}
                    ]}})),
                )
                    .into_response();
            }
            Repeated => json!({"files":[],"nextPageToken":CURSOR}),
            Omitted | AfterMove => json!({"files":[a]}),
        })
        .into_response();
    }
    let id = uri.path().strip_prefix("/drive/v3/files/").unwrap();
    assert!(matches!(id, "A" | "B" | "C"));
    if query.get("alt").is_some_and(|v| v == "media") {
        assert!(!(personal && stage == Moving && id == "B"));
        return match id {
            "A" if stage == Overlap => "Revised truck assignment",
            "A" => "Truck assignment",
            "B" => "Trailer reservation",
            _ => "Delayed addition",
        }
        .into_response();
    }
    let mut metadata = file(id, stage);
    if id == "B" && matches!(stage, Moving | AfterMove) {
        metadata["parents"] = json!(["OtherFolder"]);
    }
    Json(metadata).into_response()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn drive_folder_restarts_after_overlap_and_reconciles_only_confirmed_absence(
    pool: sqlx::PgPool,
) {
    use Listing::*;
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Harbor", "Source owner").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let key = notion_tests::keyring();
    let stages = Arc::new(Mutex::new(Original));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let app = routes()
        .layer(Extension(CredentialKey(Some(key.clone()))))
        .with_state(store.clone())
        .merge(
            Router::new()
                .route("/drive/v3/{*path}", get(drive))
                .with_state(stages.clone()),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let connection = store
        .register_knowledge_source(
            &owner,
            NewSource {
                label: "Office files".into(),
                provider: "google.drive".into(),
                endpoint: format!("{origin}/drive/v3"),
                index_credential: Some("drive-index-fixture".into()),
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
                label: "Shipping".into(),
                external_id: "Dock".into(),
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
                subject: "Warehouse reader".into(),
                credential: "drive-reader-fixture".into(),
                expires_at: Utc::now() + chrono::Duration::hours(1),
            },
            &key,
        )
        .await
        .unwrap();

    let step = async |phase| {
        *stages.lock().unwrap() = phase;
        sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
            .bind(collection)
            .execute(&pool)
            .await
            .unwrap();
        let restart = Store::from_pool(pool.clone()).await.unwrap();
        assert!(poll(&restart, &key).await.unwrap());
        restart.sync_status(&owner, collection).await.unwrap()
    };
    let checkpoint = async || {
        sqlx::query_as::<_, (Uuid, Option<Vec<u8>>)>(
            "SELECT scan_id,cursor_secret FROM knowledge_sync WHERE collection_id=$1",
        )
        .bind(collection)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let objects = async || {
        sqlx::query_as::<_,(String,i64,bool)>("SELECT external_id,revision,removed FROM knowledge_objects WHERE collection_id=$1 ORDER BY external_id")
        .bind(collection).fetch_all(&pool).await.unwrap()
    };
    let search = async || {
        store
            .search_knowledge(
                &owner,
                KnowledgeQuery {
                    query: "trailer".into(),
                    collection_id: Some(collection),
                    limit: None,
                },
            )
            .await
            .unwrap()
    };
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let lookup = async || {
        client
            .post(format!(
                "{origin}/api/v1/knowledge/collections/{collection}/lookup"
            ))
            .bearer_auth(&token)
            .json(&json!({"query":"trailer"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };

    let initial = step(Original).await;
    assert_eq!(initial.indexed, 2);
    assert!(search().await.is_empty());
    assert_eq!(lookup().await[0]["text"], "Trailer reservation");
    let citation = search().await.remove(0).citation_id;
    let original = objects().await;
    for phase in [Contradictory, Duplicate] {
        let invalid = step(phase).await;
        assert_eq!(invalid.state, "malformed", "{phase:?}");
        assert_eq!(invalid.completed_at, initial.completed_at);
        assert_eq!(objects().await, original);
        assert!(store.checked_citation(&owner, citation).await.is_ok());
    }
    assert_eq!(step(First).await.pages, 1);
    let partial = checkpoint().await;
    assert!(partial.1.is_some());

    let throttled = step(Throttle).await;
    assert_eq!(throttled.state, "throttled");
    assert!(throttled.due_at > Utc::now() + chrono::Duration::seconds(160));
    assert!(!poll(&store, &key).await.unwrap());
    assert_eq!(checkpoint().await, partial);
    assert_eq!(step(Incomplete).await.state, "unavailable");
    assert_eq!(objects().await, original);
    assert_eq!(checkpoint().await, partial);
    // The last page contains an unseen C and a changed A already in the
    // first page. That does not establish that B has been removed.
    let overlap = step(Overlap).await;
    assert_eq!(
        objects().await,
        original,
        "an overlapping page changed the index"
    );
    assert_eq!(overlap.completed_at, initial.completed_at);
    assert_eq!(overlap.pages, 0);
    assert_eq!(overlap.state, "cursor_expired");
    let restart = checkpoint().await;
    assert!(restart.1.is_none());
    assert_ne!(restart.0, partial.0);
    assert_eq!(
        store
            .checked_citation(&owner, citation)
            .await
            .unwrap()
            .hit
            .excerpt,
        "Trailer reservation"
    );
    assert_eq!(step(Complete).await.state, "current");
    assert_eq!(objects().await, original);
    let omitted = step(Omitted).await;
    assert_eq!(
        objects().await,
        original,
        "a silently omitted file was marked removed"
    );
    assert_eq!(omitted.state, "cursor_expired");
    assert_eq!(step(Complete).await.state, "current");
    assert_eq!(lookup().await[0]["text"], "Trailer reservation");
    for phase in [Rejected, Repeated] {
        assert_eq!(step(First).await.pages, 1);
        let before = checkpoint().await;
        // Lose the poller after it acquires this checkpoint. Another
        // poller recovers, then the old one tries to finish and to fail.
        sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
            .bind(collection)
            .execute(&pool)
            .await
            .unwrap();
        let stale = store.claim_scan().await.unwrap().unwrap();
        sqlx::query("UPDATE knowledge_sync SET lease_until=now()-interval '1 second' WHERE collection_id=$1")
            .bind(collection).execute(&pool).await.unwrap();
        let rejected = step(phase).await;
        assert_eq!(rejected.state, "cursor_expired", "{phase:?}");
        assert_eq!(rejected.pages, 0);
        assert_eq!(objects().await, original);
        let after = checkpoint().await;
        assert_ne!(before.0, after.0);
        assert!(after.1.is_none());
        assert_eq!(step(Complete).await.state, "current");
        let current = checkpoint().await;
        assert!(store.finish_scan(&stale, &key, vec![], None).await.is_err());
        assert!(
            store
                .fail_scan(&stale, "cursor_expired", None)
                .await
                .is_err()
        );
        assert_eq!(checkpoint().await, current);
        assert_eq!(objects().await, original);
    }
    // The last downloaded file moved before metadata was checked. Do not
    // index its stale bytes or erase it until a complete later scan.
    let moved = step(Moving).await;
    assert_eq!(moved.state, "denied");
    assert_eq!(objects().await, original);
    assert_eq!(lookup().await, json!([]));
    assert!(store.checked_citation(&owner, citation).await.is_err());
    let final_state = step(AfterMove).await;
    assert_eq!(final_state.indexed, 1);
    assert_eq!(final_state.state, "current");
    assert_eq!(
        objects().await,
        vec![("A".into(), 1, false), ("B".into(), 1, true)]
    );
    let revisions: i64 = sqlx::query_scalar("SELECT count(*) FROM knowledge_revisions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(revisions, 2);
    server.abort();
}
