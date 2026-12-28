use super::*;
use tokio::sync::Notify;

// A lookup has already confirmed the first result and is waiting for the
// second. The source then denies the owner access to the first result.
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn direct_withdrawal_during_lookup_preserves_the_other_readers_access(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let key = keyring();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let waiting = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let started = waiting.clone();
    let released = resume.clone();
    let phase = Arc::new(AtomicUsize::new(0));
    let stage = phase.clone();
    let app = routes()
        .route("/v1/{*path}",get(move |OriginalUri(uri):OriginalUri, headers:HeaderMap| {
            let stage=stage.clone();
            let started=started.clone();
            let released=released.clone();
            async move {
                let block = |id: &str, text: &str| json!({"id":id,"object":"block","type":"paragraph",
                    "paragraph":{"rich_text":[{"plain_text":text}]},"last_edited_time":EDIT,
                    "parent":{"type":"page_id","page_id":PAGE},"has_children":false,"in_trash":false});
                let mut a = block(SECTION,"Restricted A");
                let b = block(NOTE,"Restricted B");
                let auth=&headers[header::AUTHORIZATION];
                let response = if uri.path()==format!("/v1/pages/{PAGE}") {
                    json!({"object":"page","id":PAGE,"properties":{"title":{"type":"title","title":[{"plain_text":"Finance"}]}},
                        "last_edited_time":EDIT, "in_trash":false,"url":"https://www.notion.so/Finance"})
                } else if uri.path()==format!("/v1/blocks/{PAGE}/children") {
                    assert_eq!(auth,"Bearer index-fixture");
                    let results = if stage.load(Ordering::SeqCst)==4 { vec![b] } else { vec![a,b] };
                    json!({"object":"list","has_more":false,"next_cursor":null,"results":results})
                } else if uri.path()==format!("/v1/blocks/{SECTION}") {
                    if auth=="Bearer index-fixture" && stage.load(Ordering::SeqCst)==4 {
                        a["in_trash"]=json!(true);
                    }
                    if auth=="Bearer owner-fixture" && stage.load(Ordering::SeqCst)==2 {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    if auth=="Bearer owner-fixture" && stage.load(Ordering::SeqCst)==3 {
                        started.notify_one();
                        released.notified().await;
                    }
                    a
                } else {
                    assert_eq!(uri.path(),format!("/v1/blocks/{NOTE}"));
                    if auth=="Bearer owner-fixture" && stage.load(Ordering::SeqCst)==1 {
                        started.notify_one();
                        released.notified().await;
                    }
                    b
                };
                Json(response).into_response()
            }
        }))
        .layer(Extension(CredentialKey(Some(key.clone()))))
        .with_state(store.clone());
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
    let analyst = store.authenticate(&personal).await.unwrap();
    store
        .bind_source_identity(
            &analyst,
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
    assert!(poll(&store, &key).await.unwrap());
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let lookup = |session: &str| {
        client
            .post(format!(
                "{base}/api/v1/knowledge/collections/{collection}/lookup"
            ))
            .bearer_auth(session)
            .json(&json!({"query":"restricted"}))
            .send()
    };
    let direct = || {
        client
            .post(format!("{base}/api/v1/knowledge/sources/{source}/fetch"))
            .bearer_auth(&token)
            .json(&json!({"operation":"read","collection":collection,"item":SECTION}))
            .send()
    };
    let visible = |r: reqwest::Response| async {
        r.error_for_status().unwrap().json::<Value>().await.unwrap()
    };
    let invited = visible(lookup(&personal).await.unwrap()).await;
    assert_eq!(invited.as_array().unwrap().len(), 2);
    let citation = store
        .search_knowledge(
            &analyst,
            KnowledgeQuery {
                query: SECTION.into(),
                collection_id: Some(collection),
                limit: Some(1),
            },
        )
        .await
        .unwrap()[0]
        .citation_id;
    phase.store(1, Ordering::SeqCst);
    let pending = tokio::spawn(lookup(&token));
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified())
        .await
        .unwrap();
    assert!(store.resolve_knowledge_hit(&admin, citation).await.is_ok());
    phase.store(2, Ordering::SeqCst);
    assert_eq!(direct().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert!(store.resolve_knowledge_hit(&admin, citation).await.is_err());
    assert!(
        store
            .resolve_knowledge_hit(&analyst, citation)
            .await
            .is_ok()
    );
    resume.notify_one();
    let items = visible(pending.await.unwrap().unwrap()).await;
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(items[0]["id"], NOTE);
    assert!(!items.to_string().contains("Restricted A"));
    phase.store(0, Ordering::SeqCst);
    assert_eq!(
        visible(lookup(&token).await.unwrap())
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
    phase.store(3, Ordering::SeqCst);
    let late = tokio::spawn(direct());
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified())
        .await
        .unwrap();
    assert!(store.resolve_knowledge_hit(&admin, citation).await.is_err());
    phase.store(2, Ordering::SeqCst);
    assert_eq!(direct().await.unwrap().status(), StatusCode::NOT_FOUND);
    resume.notify_one();
    let late = late.await.unwrap().unwrap();
    assert_eq!(late.status(), StatusCode::FORBIDDEN);
    assert!(!late.text().await.unwrap().contains("Restricted A"));
    assert!(store.resolve_knowledge_hit(&admin, citation).await.is_err());
    assert!(
        store
            .resolve_knowledge_hit(&analyst, citation)
            .await
            .is_ok()
    );
    // A completed scan loses the item, then a later scan finds the same
    // upstream revision. Neither an old grant nor pending read can return.
    phase.store(3, Ordering::SeqCst);
    let late = tokio::spawn(lookup(&token));
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified())
        .await
        .unwrap();
    // A terminal list first suspends the absent block's proofs. Keep the
    // deletion visible for the separate direct check before bringing it back.
    for (stage, expected, indexed, removed, pending) in [
        (4, "scanning", 2, 0, Some(1)),
        (4, "current", 1, 1, None),
        (0, "current", 2, 0, None),
    ] {
        phase.store(stage, Ordering::SeqCst);
        // This is a forced scan, not a check of the scheduler's time boundary.
        // A fixture must never clear a lease or override a failed scan.
        let ready = sqlx::query(
            "UPDATE knowledge_sync SET due_at='epoch'
             WHERE collection_id=$1 AND lease_id IS NULL AND failures=0",
        )
        .bind(collection)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(ready.rows_affected(), 1);
        assert!(
            poll(&store, &key).await.unwrap(),
            "missing scan for stage {stage}"
        );
        let status = store.sync_status(&admin, collection).await.unwrap();
        assert_eq!(status.state, expected);
        assert_eq!((status.indexed, status.removed), (indexed, removed));
        assert_eq!(status.pending_recheck, pending);
        let items = store
            .search_knowledge(
                &analyst,
                KnowledgeQuery {
                    query: "restricted".into(),
                    collection_id: Some(collection),
                    limit: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            items.len(),
            1,
            "only the continuously present block may keep its proof"
        );
        assert_eq!(items[0].external_id, NOTE);
        assert!(
            store
                .resolve_knowledge_hit(&analyst, citation)
                .await
                .is_err()
        );
    }
    resume.notify_one();
    let retained = visible(late.await.unwrap().unwrap()).await;
    assert_eq!(retained.as_array().unwrap().len(), 1);
    assert_eq!(retained[0]["id"], NOTE);
    assert!(store.resolve_knowledge_hit(&admin, citation).await.is_err());
    assert_eq!(
        visible(lookup(&personal).await.unwrap())
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(
        store
            .resolve_knowledge_hit(&analyst, citation)
            .await
            .is_ok()
    );
    server.abort();
}
