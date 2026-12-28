use super::*;

const FIRST: &str = "33000000-0000-4000-8000-000000000004";

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Original,
    DenyConfirmation,
    ThrottleConfirmation,
    RepeatedImage,
    CrossLimit,
    BoundaryBecameText,
    ImageBecameText,
    TextBecameImage,
    MoveAtTail,
    Moved,
    MoveWithoutEdit,
    Reordered,
    DenyProbe,
    MissingProbe,
    ThrottleProbe,
}

async fn provider(
    State(stage): State<Arc<Mutex<Stage>>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    assert_eq!(headers["notion-version"], "2026-12-01");
    if uri.path() == format!("/v1/pages/{PAGE}") {
        return Json(json!({"object":"page","id":PAGE,"in_trash":false,
            "properties":{},"last_edited_time":EDIT}))
        .into_response();
    }
    assert_eq!(headers[header::AUTHORIZATION], "Bearer index-fixture");
    let mut stage = stage.lock().unwrap();
    let moved = matches!(*stage, Stage::Moved | Stage::Reordered);
    let section = json!({"id":SECTION,"object":"block","type":"toggle",
        "toggle":{"rich_text":[{"plain_text":"Schedule"}]},
        "parent":{"type":"page_id","page_id":PAGE},
        "last_edited_time":if *stage==Stage::Moved {"2026-11-09T12:11:00Z"} else {EDIT},
        "has_children":true,"in_trash":false});
    if uri.path() == format!("/v1/blocks/{SECTION}") {
        return Json(section).into_response();
    }
    let leaf = |id: &str, nested: bool| {
        let parent = if nested {
            json!({"type":"block_id","block_id":SECTION})
        } else {
            json!({"type":"page_id","page_id":PAGE})
        };
        json!({"id":id,"object":"block","type":"paragraph","parent":parent,
            "paragraph":{"rich_text":[{"plain_text":if id == NOTE {"Cutover Friday"} else {"Prepare handoff"}}]},
            "last_edited_time":EDIT,"has_children":false,"in_trash":false})
    };
    let image = |id: &str| {
        json!({
            "object":"block","id":id,"type":"image","in_trash":false,"has_children":false,
            "parent":{"type":"page_id","page_id":PAGE},"image":{"caption":"Do not disclose"}
        })
    };
    if uri.path() == format!("/v1/blocks/{NOTE}") {
        return match *stage {
            Stage::DenyProbe => StatusCode::FORBIDDEN.into_response(),
            Stage::MissingProbe => StatusCode::NOT_FOUND.into_response(),
            Stage::ThrottleProbe => (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "180")],
            )
                .into_response(),
            Stage::Reordered => Json(leaf(NOTE, true)).into_response(),
            _ => panic!("unexpected direct block verification"),
        };
    }
    let (rows, next) = if uri.path() == format!("/v1/blocks/{PAGE}/children") {
        match uri.query().unwrap() {
            "page_size=50" if *stage == Stage::DenyConfirmation => {
                return StatusCode::FORBIDDEN.into_response();
            }
            "page_size=50" if *stage == Stage::ThrottleConfirmation => {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(header::RETRY_AFTER, "180")],
                )
                    .into_response();
            }
            "page_size=50" => (vec![image("private-image"), section], Some("root-tail")),
            "page_size=50&start_cursor=root-tail" => {
                if *stage == Stage::MoveAtTail {
                    *stage = Stage::Moved;
                } else if *stage == Stage::MoveWithoutEdit {
                    *stage = Stage::Reordered;
                }
                let rows = match *stage {
                    Stage::Moved | Stage::Reordered => vec![],
                    Stage::RepeatedImage => vec![image("private-image")],
                    Stage::BoundaryBecameText => vec![leaf("boundary", false)],
                    Stage::ImageBecameText => vec![leaf("private-image", false)],
                    Stage::TextBecameImage => vec![image(FIRST)],
                    _ => vec![leaf(NOTE, false)],
                };
                (rows, None)
            }
            _ => panic!("unexpected page cursor"),
        }
    } else {
        assert_eq!(uri.path(), format!("/v1/blocks/{SECTION}/children"));
        match uri.query().unwrap() {
            "page_size=50" => {
                let mut rows = vec![leaf(FIRST, true)];
                if *stage == Stage::CrossLimit {
                    for id in ["boundary", "overflow"] {
                        let mut row = image(id);
                        row["parent"] = json!({"type":"block_id","block_id":SECTION});
                        rows.push(row);
                    }
                }
                (rows, Some("inner-tail"))
            }
            "page_size=50&start_cursor=inner-tail" => {
                let rows = if moved {
                    vec![leaf(NOTE, true)]
                } else {
                    vec![]
                };
                (rows, None)
            }
            _ => panic!("unexpected nested cursor"),
        }
    };
    Json(json!({"object":"list","results":rows,"has_more":next.is_some(),"next_cursor":next}))
        .into_response()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn a_note_moved_behind_the_provider_cursor_stays_indexed_until_a_coherent_rescan(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let key = keyring();
    let stage = Arc::new(Mutex::new(Stage::Original));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/v1/{*path}", get(provider))
        .with_state(stage.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_, collection) = select_page(&pool, &store, &admin, &base, &key).await;
    let step = async |mode| {
        *stage.lock().unwrap() = mode;
        force_next_page(&pool, collection).await;
        let resumed = Store::from_pool(pool.clone()).await.unwrap();
        assert!(poll(&resumed, &key).await.unwrap());
        resumed.sync_status(&admin, collection).await.unwrap()
    };
    let before_tail = async |mode| {
        for pages in 1..=3 {
            let saved = step(mode).await;
            assert_eq!(saved.state, "scanning");
            assert_eq!(saved.pages, pages);
            let active = saved.skip_progress.as_ref().unwrap();
            assert_eq!((active.batches, active.media), (pages, 1));
        }
    };
    let receipt_count = async || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM knowledge_skip_receipts WHERE collection_id=$1",
        )
        .bind(collection)
        .fetch_one(&pool)
        .await
        .unwrap()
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
    // Cross the receipt limit inside a two-block batch, then resume twice
    // with a new Store. Seed the preceding receipts instead of 1,311 HTTP pages.
    let first = step(Stage::Original).await;
    assert_eq!(first.skip_progress.unwrap().media, 1);
    sqlx::query(
        "INSERT INTO knowledge_skip_receipts (collection_id, fingerprint)
         SELECT $1, sha256(int4send(i)) FROM generate_series(1,65534) AS i",
    )
    .bind(collection)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE knowledge_sync SET skip_progress=jsonb_set(skip_progress,'{media}','65535')
         WHERE collection_id=$1",
    )
    .bind(collection)
    .execute(&pool)
    .await
    .unwrap();
    for pages in 2..=3 {
        let over = step(Stage::CrossLimit).await;
        assert_eq!((over.state.as_str(), over.pages), ("scanning", pages));
        assert!(over.skip_progress.is_none());
        assert!(over.skip_completed.is_none());
    }
    let held = checkpoint().await;
    for duplicate in [
        Stage::RepeatedImage,
        Stage::BoundaryBecameText,
        Stage::ImageBecameText,
        Stage::TextBecameImage,
    ] {
        let rejected = step(duplicate).await;
        assert_eq!(rejected.state, "invalid_page");
        assert_eq!(rejected.indexed, 2);
        assert!(rejected.skip_progress.is_none());
        assert_eq!(receipt_count().await, 65_536);
        assert_eq!(checkpoint().await, held);
    }
    let finished = step(Stage::Original).await;
    assert_eq!(finished.state, "current");
    assert!(finished.skip_completed.is_none());
    assert_eq!(receipt_count().await, 0);

    before_tail(Stage::Original).await;
    assert_eq!(receipt_count().await, 1);
    let original = step(Stage::Original).await;
    assert!(original.skip_progress.is_none());
    assert_eq!(original.skip_completed.as_ref().unwrap().media, 1);
    assert_eq!(receipt_count().await, 0);
    assert_eq!(original.state, "current");
    assert_eq!(original.indexed, 3);
    before_tail(Stage::Original).await;
    let saved = checkpoint().await;
    assert!(saved.1.is_some());
    for (mode, expected) in [
        (Stage::RepeatedImage, "invalid_page"),
        (Stage::ImageBecameText, "invalid_page"),
        (Stage::TextBecameImage, "invalid_page"),
        (Stage::DenyConfirmation, "denied"),
        (Stage::ThrottleConfirmation, "throttled"),
    ] {
        let blocked = step(mode).await;
        assert_eq!(blocked.state, expected);
        assert_eq!(blocked.indexed, 3);
        assert_eq!(blocked.pages, 3);
        assert_eq!(blocked.skip_progress.as_ref().unwrap().media, 1);
        assert_eq!(blocked.skip_completed.as_ref().unwrap().media, 1);
        assert_eq!(receipt_count().await, 1);
        assert_eq!(blocked.completed_at, original.completed_at);
        assert_eq!(checkpoint().await, saved);
        if mode == Stage::ThrottleConfirmation {
            assert!(blocked.due_at > Utc::now() + chrono::Duration::seconds(150));
        }
        assert!(!poll(&store, &key).await.unwrap());
    }
    let changed = step(Stage::MoveAtTail).await;
    assert_eq!(
        changed.indexed, 3,
        "a still-visible note was marked removed"
    );
    assert_eq!(changed.state, "cursor_expired");
    assert_eq!(changed.completed_at, original.completed_at);
    assert_eq!(changed.pages, 0);
    assert!(changed.skip_progress.is_none());
    assert_eq!(changed.skip_completed.as_ref().unwrap().media, 1);
    assert_eq!(receipt_count().await, 0);
    let reset = checkpoint().await;
    assert_ne!(reset.0, saved.0);
    assert!(reset.1.is_none());

    // The selected page and the enclosing section can both keep their
    // timestamps when the note changes parent behind the saved cursor.
    before_tail(Stage::Original).await;
    let quiet = step(Stage::MoveWithoutEdit).await;
    assert_eq!(
        quiet.indexed, 3,
        "lost a live note without a timestamp change"
    );
    assert_eq!(quiet.state, "scanning");
    assert_eq!(quiet.pending_recheck, Some(1));
    assert_eq!(quiet.completed_at, original.completed_at);
    assert_eq!(quiet.removed, 0);
    let pending = checkpoint().await;
    assert!(pending.1.is_none());
    for (mode, reason) in [
        (Stage::DenyProbe, "denied"),
        (Stage::MissingProbe, "missing"),
        (Stage::ThrottleProbe, "throttled"),
    ] {
        let held = step(mode).await;
        assert_eq!(held.state, reason);
        assert_eq!(held.removed, 0);
        assert_eq!(held.completed_at, original.completed_at);
        assert_eq!(held.skip_progress.as_ref().unwrap().media, 1);
        assert_eq!(checkpoint().await, pending);
        if mode == Stage::ThrottleProbe {
            assert!(held.due_at > Utc::now() + chrono::Duration::seconds(150));
            assert!(!poll(&store, &key).await.unwrap());
        }
    }
    let discovered = step(Stage::Reordered).await;
    assert_eq!(discovered.state, "cursor_expired");
    assert_eq!(discovered.indexed, 3);
    assert_eq!(discovered.pages, 0);
    assert_eq!(receipt_count().await, 0);
    assert_ne!(checkpoint().await.0, pending.0);
    before_tail(Stage::Reordered).await;
    let recovered = step(Stage::Reordered).await;
    assert_eq!(recovered.state, "current");
    assert_eq!(recovered.indexed, 3);
    before_tail(Stage::Reordered).await;
    assert_eq!(step(Stage::Reordered).await.state, "current");
    let revisions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM knowledge_revisions r JOIN knowledge_objects o ON o.id=r.object_id WHERE o.collection_id=$1 AND o.external_id=$2"
    ).bind(collection).bind(NOTE).fetch_one(&pool).await.unwrap();
    assert_eq!(
        revisions, 2,
        "one confirmed move should produce exactly one revision"
    );
    server.abort();
}
