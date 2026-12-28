use super::*;

#[derive(Clone, Copy, PartialEq)]
enum StateOfBranch {
    Current,
    MoveDuringRead,
    Moved,
    ThrottleAfterRead,
    Throttled,
    Removed,
}

async fn branch(
    State(state): State<Arc<Mutex<StateOfBranch>>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    use StateOfBranch::*;
    if uri.path() == format!("/v1/pages/{PAGE}") {
        // The page itself has not been edited, even when a section moves.
        return Json(json!({"object":"page","id":PAGE,"properties":{},
            "in_trash":false,"last_edited_time":EDIT}))
        .into_response();
    }
    assert_eq!(headers[header::AUTHORIZATION], "Bearer index-fixture");
    let mut state = state.lock().unwrap();
    if *state == Removed {
        for id in [SECTION, NOTE] {
            if uri.path() == format!("/v1/blocks/{id}") {
                return Json(json!({"object":"block","id":id,"in_trash":true})).into_response();
            }
        }
    }
    let section = json!({"id":SECTION,"object":"block","type":"toggle",
        "toggle":{"rich_text":[{"plain_text":"Schedule"}]},
        "parent":{"type":"page_id","page_id":if *state == Moved {"another-page"}else{PAGE}},
        "last_edited_time":EDIT,"has_children":true,"in_trash":false});
    if uri.path() == format!("/v1/blocks/{SECTION}") {
        if *state == Throttled {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "180")],
            )
                .into_response();
        }
        return Json(section).into_response();
    }
    let rows = if uri.path() == format!("/v1/blocks/{PAGE}/children") {
        if *state == Removed {
            vec![]
        } else {
            vec![section]
        }
    } else {
        assert_eq!(uri.path(), format!("/v1/blocks/{SECTION}/children"));
        match *state {
            Current => vec![json!({"id":NOTE,"object":"block","type":"paragraph",
                "paragraph":{"rich_text":[{"plain_text":"Cutover Friday"}]},
                "parent":{"type":"block_id","block_id":SECTION},
                "last_edited_time":EDIT,"has_children":false,"in_trash":false})],
            MoveDuringRead => {
                *state = Moved;
                vec![]
            }
            ThrottleAfterRead => {
                *state = Throttled;
                vec![]
            }
            _ => panic!("unexpected children request"),
        }
    };
    Json(json!({"object":"list","has_more":false,"next_cursor":null,"results":rows}))
        .into_response()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn moving_the_container_during_its_last_read_cannot_reconcile_a_deletion(pool: sqlx::PgPool) {
    use StateOfBranch::*;
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let key = keyring();
    let state = Arc::new(Mutex::new(Current));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/v1/{*path}", get(branch))
        .with_state(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_, collection) = select_page(&pool, &store, &admin, &base, &key).await;
    let step = async |stage| {
        *state.lock().unwrap() = stage;
        force_next_page(&pool, collection).await;
        let restarted = Store::from_pool(pool.clone()).await.unwrap();
        assert!(poll(&restarted, &key).await.unwrap());
        restarted.sync_status(&admin, collection).await.unwrap()
    };
    assert_eq!(step(Current).await.pages, 1);
    let original = step(Current).await;
    assert_eq!(original.indexed, 2);
    assert_eq!(step(Current).await.pages, 1);
    let moved = step(MoveDuringRead).await;
    assert_eq!(moved.indexed, 2, "unconfirmed absence removed a live note");
    assert_eq!(moved.state, "cursor_expired");
    assert_eq!(moved.pages, 0);
    assert_eq!(moved.completed_at, original.completed_at);
    assert_eq!(step(Current).await.pages, 1);
    let throttled = step(ThrottleAfterRead).await;
    assert_eq!(throttled.state, "throttled");
    assert_eq!(throttled.pages, 1);
    assert_eq!(throttled.indexed, 2);
    assert_eq!(throttled.completed_at, original.completed_at);
    assert!(throttled.due_at > Utc::now() + chrono::Duration::seconds(160));
    assert!(!poll(&store, &key).await.unwrap());
    assert_eq!(step(Current).await.state, "current");
    assert_eq!(step(Removed).await.pending_recheck, Some(2));
    let removed = step(Removed).await;
    assert_eq!(removed.state, "current");
    assert_eq!(removed.indexed, 0);
    assert_eq!(removed.removed, 2);
    let revisions: i64 = sqlx::query_scalar("SELECT count(*) FROM knowledge_revisions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(revisions, 2);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn a_late_empty_reply_cannot_undo_a_recovered_notion_checkpoint(pool: sqlx::PgPool) {
    use tokio::sync::Notify;
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let key = keyring();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let waiting = arrived.clone();
    let resume = release.clone();
    let reads = Arc::new(AtomicUsize::new(0));
    let attempts = reads.clone();
    let app = Router::new().route(
        "/v1/{*path}",
        get(move |uri: OriginalUri, headers: HeaderMap| {
            let waiting = waiting.clone();
            let resume = resume.clone();
            let attempts = attempts.clone();
            async move {
                if uri.0.path() == format!("/v1/blocks/{SECTION}/children")
                    && attempts.fetch_add(1, Ordering::SeqCst) == 0
                {
                    waiting.notify_one();
                    resume.notified().await;
                    return Json(
                        json!({"object":"list","has_more":false,"next_cursor":null,"results":[]}),
                    )
                    .into_response();
                }
                branch(
                    State(Arc::new(Mutex::new(StateOfBranch::Current))),
                    uri,
                    headers,
                )
                .await
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_, collection) = select_page(&pool, &store, &admin, &base, &key).await;
    assert!(poll(&store, &key).await.unwrap());
    let checkpoint: Vec<u8> = sqlx::query_scalar(
        "UPDATE knowledge_sync SET due_at='epoch'
         WHERE collection_id=$1 AND pages=1 AND lease_id IS NULL RETURNING cursor_secret",
    )
    .bind(collection)
    .fetch_one(&pool)
    .await
    .unwrap();
    let first = store.clone();
    let first_key = key.clone();
    let old = tokio::spawn(async move { poll(&first, &first_key).await });
    tokio::time::timeout(std::time::Duration::from_secs(10), arrived.notified())
        .await
        .unwrap();
    let replacement = Store::from_pool(pool.clone()).await.unwrap();
    assert!(!poll(&replacement, &key).await.unwrap());
    let expired = sqlx::query(
        "UPDATE knowledge_sync SET lease_until=now()-interval '1 second'
        WHERE collection_id=$1 AND cursor_secret=$2 AND lease_until>now()",
    )
    .bind(collection)
    .bind(checkpoint)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(expired.rows_affected(), 1);
    assert!(poll(&replacement, &key).await.unwrap());
    let saved = replacement.sync_status(&admin, collection).await.unwrap();
    assert_eq!(saved.indexed, 2);
    assert!(saved.completed_at.is_some());
    release.notify_one();
    assert!(old.await.unwrap().unwrap());
    let final_state = store.sync_status(&admin, collection).await.unwrap();
    assert_eq!(final_state.indexed, 2);
    assert_eq!(final_state.state, "current");
    assert_eq!(final_state.completed_at, saved.completed_at);
    assert_eq!(final_state.due_at, saved.due_at);
    assert_eq!(final_state.failures, 0);
    assert_eq!(final_state.pages, 0);
    assert!(!final_state.active);
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    server.abort();
}
