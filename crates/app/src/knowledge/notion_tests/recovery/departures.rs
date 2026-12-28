use super::*;

#[derive(Default)]
struct Board {
    omitted: bool,
    returned: bool,
    checks: Vec<String>,
}

async fn response(
    State(board): State<Arc<Mutex<Board>>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    assert_eq!(headers["notion-version"], "2026-12-01");
    if uri.path() == format!("/v1/pages/{PAGE}") {
        return Json(json!({"object":"page","id":PAGE,"in_trash":false,
            "properties":{},"last_edited_time":EDIT}))
        .into_response();
    }
    let note = |id: &str| {
        json!({"object":"block","id":id,"in_trash":false,
        "parent":{"type":"page_id","page_id":PAGE},"type":"paragraph","has_children":false,
        "last_edited_time":EDIT,"paragraph":{"rich_text":[{"plain_text":format!("Invoice {id}")}]}})
    };
    let mut board = board.lock().unwrap();
    if uri.path() == format!("/v1/blocks/{PAGE}/children") {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer index-fixture");
        let mut rows: Vec<_> = (1..=6)
            .filter(|n| !board.omitted || *n == 6)
            .map(|n| note(&format!("invoice-{n}")))
            .collect();
        rows.push(
            json!({"object":"block","id":"illustration","type":"image","in_trash":false,
            "parent":{"type":"page_id","page_id":PAGE}}),
        );
        return Json(json!({"object":"list","results":rows,"has_more":false,"next_cursor":null}))
            .into_response();
    }
    let id = uri.path().strip_prefix("/v1/blocks/").unwrap();
    if headers[header::AUTHORIZATION] == "Bearer owner-fixture" {
        return Json(note(id)).into_response();
    }
    assert_eq!(headers[header::AUTHORIZATION], "Bearer index-fixture");
    board.checks.push(id.into());
    let mut row = note(id);
    row["in_trash"] = (!board.returned).into();
    Json(row).into_response()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn direct_block_checks_are_bounded_and_late_deletions_cannot_win(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Owner").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let key = keyring();
    let board = Arc::new(Mutex::new(Board::default()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/v1/{*path}", get(response))
        .with_state(board.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_, collection) = select_page(&pool, &store, &owner, &base, &key).await;
    let due = async || {
        force_next_page(&pool, collection).await;
    };
    let step = async || {
        due().await;
        let fresh = Store::from_pool(pool.clone()).await.unwrap();
        assert!(poll(&fresh, &key).await.unwrap());
        fresh.sync_status(&owner, collection).await.unwrap()
    };
    let original = step().await;
    assert_eq!(original.indexed, 6);
    let reader =
        openemployee_connectors::Client::new("notion", &format!("{base}/v1"), "owner-fixture")
            .unwrap();
    let read = async |id: &str| {
        let (permit, items) = store
            .source_candidates(&owner, collection, id)
            .await
            .unwrap();
        let (item, revision) = &items[0];
        assert_eq!(item, id);
        let proof = store
            .begin_source_read(&owner, &permit, item, revision)
            .await
            .unwrap();
        let doc = sync::normalize(reader.read_located(PAGE, id).await.unwrap(), PAGE).unwrap();
        (permit, proof, doc)
    };
    let prove = async |id: &str| {
        let (permit, proof, doc) = read(id).await;
        assert!(
            store
                .confirm_source_read(&owner, &permit, proof, &doc)
                .await
                .unwrap()
        );
        store
            .search_knowledge(
                &owner,
                KnowledgeQuery {
                    query: id.into(),
                    collection_id: Some(collection),
                    limit: Some(1),
                },
            )
            .await
            .unwrap()[0]
            .citation_id
    };
    let kept = prove("invoice-6").await;
    let hidden = prove("invoice-1").await;
    let (permit, proof, doc) = read("invoice-5").await;
    board.lock().unwrap().omitted = true;
    let pending = step().await;
    assert_eq!(pending.pending_recheck, Some(5));
    assert_eq!(pending.completed_at, original.completed_at);
    assert!(board.lock().unwrap().checks.is_empty());
    assert!(store.checked_citation(&owner, kept).await.is_ok());
    assert!(store.checked_citation(&owner, hidden).await.is_err());
    assert!(
        !store
            .confirm_source_read(&owner, &permit, proof, &doc)
            .await
            .unwrap()
    );

    due().await;
    let mut stale = store.claim_scan().await.unwrap().unwrap();
    let checked = stale.checked_departure_page(&store, &key).await.unwrap();
    assert!(checked.items.is_empty() && checked.next.is_none());
    assert_eq!(board.lock().unwrap().checks, ["invoice-1", "invoice-2"]);
    sqlx::query(
        "UPDATE knowledge_sync SET lease_until=now()-interval '1 second' WHERE collection_id=$1",
    )
    .bind(collection)
    .execute(&pool)
    .await
    .unwrap();
    board.lock().unwrap().returned = true;
    let reset = step().await;
    assert_eq!(reset.state, "cursor_expired");
    assert_eq!(reset.indexed, 6);
    assert!(store.finish_scan(&stale, &key, vec![], None).await.is_err());
    assert!(store.fail_scan(&stale, "missing", None).await.is_err());

    board.lock().unwrap().returned = false;
    board.lock().unwrap().checks.clear();
    assert_eq!(step().await.pending_recheck, Some(5));
    for removed in [2, 4, 5] {
        let status = step().await;
        assert_eq!((status.indexed, status.removed), (6 - removed, removed));
        if removed < 5 {
            assert_eq!(status.state, "scanning");
            assert_eq!(status.completed_at, original.completed_at);
            assert_eq!(status.skip_progress.unwrap().media, 1);
        } else {
            assert_eq!(status.state, "current");
            assert_eq!(status.skip_completed.unwrap().media, 1);
        }
    }
    assert_eq!(
        board.lock().unwrap().checks,
        [
            "invoice-1",
            "invoice-2",
            "invoice-3",
            "invoice-4",
            "invoice-5"
        ]
    );
    assert!(store.checked_citation(&owner, kept).await.is_ok());
    server.abort();
}
