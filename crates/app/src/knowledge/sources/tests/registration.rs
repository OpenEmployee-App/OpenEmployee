use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn source_registration_recovery_is_exact_private_and_never_recreates(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Source owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let reader = store.add_employee(&admin, "Page reader").await.unwrap().id;
    let other = store.employee_session(&admin, reader).await.unwrap();
    let key = super::super::super::notion_tests::keyring();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let app = super::super::super::routes()
        .layer(Extension(CredentialKey(Some(key))))
        .with_state(store.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let request = Uuid::new_v4().to_string();
    let api = format!("{origin}/api/v1/knowledge");
    let submit = |actor: &str| client.post(format!("{api}/sources")).bearer_auth(actor);
    let inspect = |actor: &str| {
        client
            .get(format!("{api}/source-registrations/{request}"))
            .bearer_auth(actor)
            .send()
    };
    let spec = json!({"label":"Design archive","endpoint":format!("{origin}/api/v4"),
        "provider":"gitlab","index_credential":"fixture-only-index-value"});
    let register = |body: &Value| {
        submit(&token)
            .header("Idempotency-Key", &request)
            .json(body)
            .send()
    };

    assert_eq!(
        inspect(&token)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        json!({"id":null})
    );
    for invalid in ["bad", "00000000-0000-0000-0000-000000000000"] {
        assert_eq!(
            submit(&token)
                .header("Idempotency-Key", invalid)
                .json(&spec)
                .send()
                .await
                .unwrap()
                .status(),
            400
        );
    }
    assert_eq!(
        submit(&token)
            .header("Idempotency-Key", &request)
            .header("Idempotency-Key", &request)
            .json(&spec)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(inspect(&other).await.unwrap().status(), 403);
    assert_eq!(
        submit(&other)
            .header("Idempotency-Key", &request)
            .json(&spec)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );

    // Two first deliveries may overlap, but create one connection and one history entry.
    let (a, b) = tokio::join!(register(&spec), register(&spec));
    let receipt: Value = a.unwrap().error_for_status().unwrap().json().await.unwrap();
    let id: Uuid = serde_json::from_value(receipt["id"].clone()).unwrap();
    assert_eq!(receipt, json!({"id":id}));
    assert_eq!(
        b.unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        receipt
    );
    let result = inspect(&token).await.unwrap();
    assert_eq!(result.headers()["cache-control"], "private, no-store");
    assert_eq!(result.json::<Value>().await.unwrap(), receipt);
    assert_eq!(store.knowledge_sources(&admin).await.unwrap().len(), 1);
    let entries: Vec<Value> =
        sqlx::query_scalar("SELECT detail FROM history WHERE event='knowledge.source_registered'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(entries, [json!({"connection":id})]);
    for (field, value) in [
        ("label", json!("Other title")),
        ("endpoint", json!("https://example.invalid/api/v4")),
        ("index_credential", json!("different-fixture-value")),
        ("index_credential", Value::Null),
    ] {
        let mut changed = spec.clone();
        changed[field] = value;
        assert_eq!(register(&changed).await.unwrap().status(), 409);
    }
    assert_eq!(register(&spec).await.unwrap().status(), 200);
    sqlx::query("UPDATE connections SET enabled=false WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(inspect(&token).await.unwrap().status(), 409);
    assert_eq!(register(&spec).await.unwrap().status(), 409);
    sqlx::query("DELETE FROM knowledge_sources WHERE connection_id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(inspect(&token).await.unwrap().status(), 409);
    assert_eq!(register(&spec).await.unwrap().status(), 409);
    assert!(store.knowledge_sources(&admin).await.unwrap().is_empty());

    // Older clients without this header may still intentionally register new sources.
    let legacy = submit(&token)
        .json(&spec)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let new_id = legacy.json::<Value>().await.unwrap()["id"].clone();
    assert_ne!(new_id, receipt["id"]);
    assert_eq!(store.knowledge_sources(&admin).await.unwrap().len(), 1);
    assert_eq!(inspect(&token).await.unwrap().status(), 409);
    server.abort();
}
