use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::Notify;

mod registration;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn provider_search_withdraws_only_changed_hits_and_rechecks_the_live_account(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Source owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let key = super::super::notion_tests::keyring();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let waiting = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let started = waiting.clone();
    let released = resume.clone();
    let phase = Arc::new(AtomicUsize::new(0));
    let mode = phase.clone();
    let item = |id: u64, body: &str| {
        json!({"id":1000+id,"project_id":7,"iid":id,"title":"Payroll",
        "description":body,"state":"opened","updated_at":"2026-12-01T14:00:00Z"})
    };
    let app = super::super::routes()
        .route(
            "/api/v4/projects/7/issues",
            get(
                move |headers: HeaderMap,
                      axum::extract::OriginalUri(uri): axum::extract::OriginalUri| {
                    let session = mode.load(Ordering::SeqCst);
                    let started = started.clone();
                    let released = released.clone();
                    async move {
                        if !uri.query().unwrap().contains("search=") {
                            let expected = if session == 2 {
                                "Bearer personal"
                            } else {
                                "Bearer indexing"
                            };
                            assert_eq!(headers[header::AUTHORIZATION], expected);
                            if session == 2 {
                                started.notify_one();
                                released.notified().await;
                            }
                            return Json(json!([item(1, "Restricted A"), item(2, "Restricted B")]));
                        }
                        assert_eq!(headers[header::AUTHORIZATION], "Bearer personal");
                        if session == 1 {
                            started.notify_one();
                            released.notified().await;
                        }
                        Json(json!([item(1, "Changed A")]))
                    }
                },
            ),
        )
        .route(
            "/api/v4/projects/7/issues/{iid}",
            get(move |headers: HeaderMap, Path(iid): Path<u64>| async move {
                assert!(
                    ["Bearer personal", "Bearer replacement"]
                        .contains(&headers[header::AUTHORIZATION].to_str().unwrap())
                );
                Json(item(
                    iid,
                    if iid == 1 {
                        "Restricted A"
                    } else {
                        "Restricted B"
                    },
                ))
            }),
        )
        .layer(Extension(CredentialKey(Some(key.clone()))))
        .with_state(store.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let source = store
        .register_knowledge_source(
            &admin,
            NewSource {
                label: "GitLab".into(),
                provider: "gitlab".into(),
                endpoint: format!("{base}/api/v4"),
                index_credential: Some("indexing".into()),
            },
            Some(&key),
        )
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    let bind = |credential: &str| {
        store.bind_source_identity(
            &admin,
            source,
            BindSource {
                principal_id: admin.id(),
                subject: credential.into(),
                credential: credential.into(),
                expires_at: Utc::now() + chrono::Duration::hours(1),
            },
            &key,
        )
    };
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let preview = |identity: Uuid| {
        client
            .post(format!("{base}/api/v1/knowledge/sources/{source}/preview"))
            .bearer_auth(&token)
            .json(&json!({"external_id":"7","identity":identity}))
            .send()
    };
    assert_eq!(
        preview(Uuid::nil()).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let first = bind("personal").await.unwrap();
    assert_eq!(
        preview(Uuid::new_v4()).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    phase.store(2, Ordering::SeqCst);
    let sample = tokio::spawn(preview(first));
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified())
        .await
        .unwrap();
    resume.notify_one();
    let sample: Value = sample
        .await
        .unwrap()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sample, json!({"items":2,"text_bytes":38,"more":false}));
    assert!(store.collections(&admin).await.unwrap().is_empty());
    assert!(!poll(&store, &key).await.unwrap());
    let late = tokio::spawn(preview(first));
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified())
        .await
        .unwrap();
    let collection = store
        .select_source(
            &admin,
            source,
            SelectSource {
                label: "Project".into(),
                external_id: "7".into(),
                synchronized: true,
            },
        )
        .await
        .unwrap();
    resume.notify_one();
    assert_eq!(late.await.unwrap().unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(
        preview(first).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    phase.store(0, Ordering::SeqCst);
    assert!(poll(&store, &key).await.unwrap());
    let lookup = || {
        client
            .post(format!(
                "{base}/api/v1/knowledge/collections/{collection}/lookup"
            ))
            .bearer_auth(&token)
            .json(&json!({"query":"restricted"}))
            .send()
    };
    let live = || {
        client
            .post(format!("{base}/api/v1/knowledge/sources/{source}/fetch"))
            .bearer_auth(&token)
            .json(&json!({"operation":"search","collection":collection,"query":"payroll"}))
            .send()
    };
    let cached = || {
        store.search_knowledge(
            &admin,
            KnowledgeQuery {
                query: "restricted".into(),
                collection_id: Some(collection),
                limit: None,
            },
        )
    };
    lookup().await.unwrap().error_for_status().unwrap();
    assert_eq!(cached().await.unwrap().len(), 2);
    let result: Value = live()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        result["items"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Changed A")
    );
    let remaining = cached().await.unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].external_id, "2");
    phase.store(1, Ordering::SeqCst);
    let pending = tokio::spawn(live());
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified())
        .await
        .unwrap();
    store.revoke_source_identity(&admin, first).await.unwrap();
    bind("replacement").await.unwrap();
    assert!(cached().await.unwrap().is_empty());
    lookup().await.unwrap().error_for_status().unwrap();
    resume.notify_one();
    let response = pending.await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(!response.text().await.unwrap().contains("Changed A"));
    assert_eq!(cached().await.unwrap().len(), 2);
    server.abort();
}
