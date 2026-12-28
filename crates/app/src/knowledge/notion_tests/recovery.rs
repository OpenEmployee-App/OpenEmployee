use super::*;
use std::sync::Mutex;

mod branches;
mod continuation;
mod departures;

// Force a recovery step, not a race between transaction and wall clocks.
// Keep the saved checkpoint, failure counters and any active lease intact.
async fn force_next_page(pool: &sqlx::PgPool, collection: Uuid) {
    let update = sqlx::query(
        "UPDATE knowledge_sync SET due_at='epoch'
         WHERE collection_id=$1 AND (lease_until IS NULL OR lease_until<=clock_timestamp())",
    )
    .bind(collection)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        update.rows_affected(),
        1,
        "expected one idle or expired scan"
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn truncated_and_resized_tables_preserve_prior_cells_until_a_valid_restarted_scan(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let key = keyring();
    let state = Arc::new(AtomicUsize::new(4));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = provider(pool.clone(), state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_, collection) = select_page(&pool, &store, &admin, &base, &key).await;
    let step = async |stage| {
        state.store(stage, Ordering::SeqCst);
        force_next_page(&pool, collection).await;
        let restarted = Store::from_pool(pool.clone()).await.unwrap();
        assert!(poll(&restarted, &key).await.unwrap());
        restarted.sync_status(&admin, collection).await.unwrap()
    };
    let cells = || {
        sqlx::query_as::<_, (i64, String)>(
            "SELECT o.revision,p.locator FROM knowledge_objects o JOIN knowledge_passages p
            ON p.object_id=o.id AND p.revision=o.revision
         WHERE o.collection_id=$1 AND NOT o.removed AND p.content LIKE '%Friday%'",
        )
        .bind(collection)
        .fetch_one(&pool)
    };
    let cursor = || {
        sqlx::query_scalar::<_, Option<Vec<u8>>>(
            "SELECT cursor_secret FROM knowledge_sync WHERE collection_id=$1",
        )
        .bind(collection)
        .fetch_one(&pool)
    };
    assert_eq!(step(4).await.pages, 1);
    let original = step(4).await;
    let before = cells().await.unwrap();
    assert_eq!(before, (1, format!("Table row {NOTE}, column 3")));
    assert_eq!(step(4).await.pages, 1);
    let checkpoint = cursor().await.unwrap().unwrap();
    let failed = step(TRUNCATED).await;
    assert_eq!(failed.state, "malformed");
    assert_eq!(failed.completed_at, original.completed_at);
    assert_eq!(cursor().await.unwrap(), Some(checkpoint));
    assert_eq!(cells().await.unwrap(), before);
    let resized = step(RESIZED).await;
    assert_eq!(resized.state, "cursor_expired");
    assert_eq!(resized.completed_at, original.completed_at);
    assert_eq!(resized.pages, 0);
    assert!(cursor().await.unwrap().is_none());
    assert_eq!(cells().await.unwrap(), before);
    for _ in 0..2 {
        assert_eq!(step(RESIZED).await.pages, 1);
        let done = step(RESIZED).await;
        assert_eq!(done.state, "current");
        assert_eq!(done.failures, 0);
        assert_eq!(
            cells().await.unwrap(),
            (2, format!("Table row {NOTE}, column 4"))
        );
    }
    server.abort();
}

#[derive(Clone, Copy, PartialEq)]
enum View {
    Original,
    MissingEnd,
    ConflictingParent,
    IncompleteChild,
    DuplicateTail,
    FinalCheckIncomplete,
    PageError,
    OverlappingPage,
    Denied,
    Throttled,
    UpdatedNote,
    EditDuringLastRequest,
    Edited,
    Removed,
}

async fn respond(
    State(view): State<Arc<Mutex<View>>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    let mut view = view.lock().unwrap();
    if uri.path() == format!("/v1/pages/{PAGE}") {
        let stamp = match *view {
            View::Edited => "2026-11-09T12:11:00Z",
            View::Removed => "2026-11-09T12:12:00Z",
            _ => EDIT,
        };
        let mut selected = json!({"object":"page","id":PAGE,"in_trash":false,
            "properties":{"title":{"type":"title","title":[{"plain_text":"Finance"}]}},
            "last_edited_time":stamp});
        if *view == View::PageError {
            selected["errors"] = json!([{"code":"partial"}]);
        }
        return Json(selected).into_response();
    }
    assert_eq!(headers[header::AUTHORIZATION], "Bearer index-fixture");
    if *view == View::Removed && uri.path() == format!("/v1/blocks/{NOTE}") {
        return Json(
            json!({"object":"block","id":NOTE,"type":"paragraph","in_trash":false,
            "parent":{"type":"page_id","page_id":"33000000-0000-4000-8000-000000000025"}}),
        )
        .into_response();
    }
    assert_eq!(uri.path(), format!("/v1/blocks/{PAGE}/children"));
    let block = |id: &str| {
        json!({"id":id,"object":"block","type":"paragraph",
        "paragraph":{"rich_text":[{"plain_text":"Quarterly schedule"}]},"last_edited_time":EDIT,
        "parent":{"type":"page_id","page_id":PAGE},"has_children":false,"in_trash":false})
    };
    if uri.query() == Some("page_size=50") {
        return Json(json!({"object":"list","results":[block(SECTION)],
            "has_more":true,"next_cursor":"part-2"}))
        .into_response();
    }
    assert_eq!(uri.query(), Some("page_size=50&start_cursor=part-2"));
    let results = match *view {
        View::MissingEnd => {
            return Json(json!({"object":"list","results":[],"has_more":false})).into_response();
        }
        View::DuplicateTail => {
            let tail = format!(
                r#"{{"object":"list","results":[{}],"has_more":true,"has_\u006dore":false,"next_cursor":null}}"#,
                block(NOTE)
            );
            return ([(header::CONTENT_TYPE, "application/json")], tail).into_response();
        }
        View::ConflictingParent | View::IncompleteChild | View::FinalCheckIncomplete => {
            let mut note = block(NOTE);
            note["paragraph"]["rich_text"][0]["plain_text"] = json!("Unconfirmed replacement");
            match *view {
                View::ConflictingParent => note["parent"]["block_id"] = json!(SECTION),
                View::IncompleteChild => note["error"] = json!({"code":"partial"}),
                _ => *view = View::PageError,
            }
            vec![note]
        }
        View::Denied => return StatusCode::FORBIDDEN.into_response(),
        View::OverlappingPage => {
            let mut repeated = block(SECTION);
            repeated["paragraph"]["rich_text"][0]["plain_text"] = json!("Unexpected duplicate");
            vec![repeated]
        }
        View::Throttled => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "120")],
            )
                .into_response();
        }
        View::UpdatedNote => {
            let mut note = block(NOTE);
            note["paragraph"]["rich_text"][0]["plain_text"] = json!("Corrected quarterly schedule");
            vec![note]
        }
        View::EditDuringLastRequest => {
            // The cursor still returns a syntactically complete list even
            // though the underlying page changed during this request.
            *view = View::Edited;
            vec![]
        }
        View::Removed => vec![],
        _ => vec![block(NOTE)],
    };
    Json(json!({"object":"list","results":results,"has_more":false,"next_cursor":null}))
        .into_response()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn incomplete_denied_and_throttled_pages_keep_the_checkpoint_and_prior_index(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let key = keyring();
    let view = Arc::new(Mutex::new(View::Original));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/v1/{*path}", get(respond))
        .with_state(view.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_, collection) = select_page(&pool, &store, &admin, &base, &key).await;
    let step = async |stage| {
        *view.lock().unwrap() = stage;
        force_next_page(&pool, collection).await;
        // The poller has no in-memory cursor or authority from its prior call.
        let restarted = Store::from_pool(pool.clone()).await.unwrap();
        assert!(poll(&restarted, &key).await.unwrap());
        restarted.sync_status(&admin, collection).await.unwrap()
    };
    assert_eq!(step(View::Original).await.pages, 1);
    let original = step(View::Original).await;
    assert_eq!(original.indexed, 2);
    assert_eq!(step(View::Original).await.pages, 1);
    let saved = || {
        sqlx::query_as::<_, (Uuid, Vec<u8>)>(
            "SELECT scan_id,cursor_secret FROM knowledge_sync WHERE collection_id=$1",
        )
        .bind(collection)
        .fetch_one(&pool)
    };
    let checkpoint = saved().await.unwrap();
    let history = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM knowledge_revisions").fetch_one(&pool)
    };
    for (view, expected) in [
        (View::MissingEnd, "malformed"),
        (View::ConflictingParent, "malformed"),
        (View::IncompleteChild, "malformed"),
        (View::DuplicateTail, "malformed"),
        (View::FinalCheckIncomplete, "malformed"),
        (View::OverlappingPage, "invalid_page"),
        (View::Denied, "denied"),
        (View::Throttled, "throttled"),
    ] {
        let failed = step(view).await;
        assert_eq!(failed.state, expected);
        assert_eq!(failed.indexed, 2);
        assert_eq!(failed.completed_at, original.completed_at);
        assert_eq!(failed.pages, 1);
        assert!(!failed.active);
        assert!(saved().await.unwrap() == checkpoint);
        assert_eq!(history().await.unwrap(), 2);
        if view == View::Throttled {
            assert!(failed.due_at > Utc::now() + chrono::Duration::seconds(100));
        }
        assert!(!poll(&store, &key).await.unwrap());
    }
    let updated = step(View::UpdatedNote).await;
    assert_eq!(updated.state, "current");
    assert_eq!(updated.indexed, 2);
    assert_eq!(updated.failures, 0);
    assert_eq!(history().await.unwrap(), 3);
    // A second complete pass over the same edit is not another revision.
    assert_eq!(step(View::UpdatedNote).await.pages, 1);
    assert_eq!(step(View::UpdatedNote).await.state, "current");
    assert_eq!(history().await.unwrap(), 3);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn restarted_final_page_does_not_remove_unseen_blocks_during_an_edit(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let key = keyring();
    let view = Arc::new(Mutex::new(View::Original));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/v1/{*path}", get(respond))
        .with_state(view.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_, collection) = select_page(&pool, &store, &admin, &base, &key).await;
    let step = async |store: &Store| {
        force_next_page(&pool, collection).await;
        assert!(poll(store, &key).await.unwrap());
        store.sync_status(&admin, collection).await.unwrap()
    };
    assert_eq!(step(&store).await.pages, 1);
    let original = step(&store).await;
    assert_eq!(original.indexed, 2);
    assert!(original.completed_at.is_some());
    *view.lock().unwrap() = View::EditDuringLastRequest;
    assert_eq!(step(&store).await.pages, 1);
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    let interrupted = step(&restarted).await;
    assert_eq!(interrupted.indexed, 2);
    assert_eq!(interrupted.completed_at, original.completed_at);
    assert_eq!(interrupted.state, "cursor_expired");
    assert_eq!(interrupted.pages, 0);
    assert!(!interrupted.active);
    assert!(interrupted.due_at > Utc::now());
    let retry = Store::from_pool(pool.clone()).await.unwrap();
    assert_eq!(step(&retry).await.pages, 1);
    let complete = step(&retry).await;
    assert_eq!(complete.state, "current");
    assert_eq!(complete.indexed, 2);
    assert_eq!(complete.failures, 0);
    *view.lock().unwrap() = View::Removed;
    assert_eq!(step(&retry).await.indexed, 2);
    assert_eq!(step(&retry).await.pending_recheck, Some(1));
    assert_eq!(step(&retry).await.indexed, 1);
    let history: i64 = sqlx::query_scalar("SELECT count(*) FROM knowledge_revisions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(history, 2);
    server.abort();
}
