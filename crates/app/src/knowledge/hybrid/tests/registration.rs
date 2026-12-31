use super::*;

pub(super) async fn check(
    store: &Store,
    admin: &Human,
    token: &str,
    base: &str,
    settings: &Value,
) -> (Uuid, Uuid) {
    let collection = store
        .create_collection(admin, Uuid::new_v4(), "Registrations")
        .await
        .unwrap();
    let separate = store
        .create_collection(admin, Uuid::new_v4(), "Other source")
        .await
        .unwrap();
    let employee = store
        .add_employee(admin, "Second operator")
        .await
        .unwrap()
        .id;
    let second = store.employee_session(admin, employee).await.unwrap();
    let revision = store
        .set_collection_grant(
            admin,
            collection,
            1,
            employee,
            Some(CollectionGrant {
                principal_id: employee,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let request = Uuid::new_v4();
    let key = request.to_string();
    let path = |source| format!("{base}/collections/{source}/hybrid");
    let create = |source: Uuid, actor: &str, body: &Value| {
        client.put(path(source)).bearer_auth(actor).json(body)
    };
    let register = |actor: &str| {
        create(collection, actor, settings)
            .header("Idempotency-Key", &key)
            .send()
    };
    let lookup = |source: Uuid, actor: &str| {
        client
            .get(format!("{}/registrations/{key}", path(source)))
            .bearer_auth(actor)
            .send()
    };
    for invalid in ["invalid", "00000000-0000-0000-0000-000000000000"] {
        assert_eq!(
            create(collection, token, settings)
                .header("Idempotency-Key", invalid)
                .send()
                .await
                .unwrap()
                .status(),
            400
        );
    }
    assert_eq!(
        create(collection, token, settings)
            .header("Idempotency-Key", &key)
            .header("Idempotency-Key", &key)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    let missing = json!({"generation":null});
    assert_eq!(
        lookup(collection, token)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        missing
    );
    assert_eq!(lookup(collection, &second).await.unwrap().status(), 403);
    assert_eq!(register(&second).await.unwrap().status(), 403);
    let (a, b) = tokio::join!(register(token), register(token));
    let a = a.unwrap();
    assert_eq!(a.status(), 201);
    let receipt = a.json::<Value>().await.unwrap();
    let generation: Uuid = serde_json::from_value(receipt["generation"].clone()).unwrap();
    assert_eq!(receipt, json!({"generation":generation}));
    assert_eq!(
        b.unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        receipt
    );
    let result = lookup(collection, token).await.unwrap();
    assert_eq!(result.headers()["cache-control"], "private, no-store");
    assert_eq!(result.json::<Value>().await.unwrap(), receipt);
    let count:i64 = sqlx::query_scalar("SELECT count(*) FROM history WHERE event='knowledge.index_created' AND detail->>'collection'=$1")
        .bind(collection.to_string()).fetch_one(store.postgres()).await.unwrap();
    assert_eq!(count, 1);
    assert_eq!(
        store
            .search_generations(admin, collection)
            .await
            .unwrap()
            .len(),
        1
    );
    let mut changed = settings.clone();
    changed["dimensions"] = json!(17);
    let mut switched = settings.clone();
    switched["rerank_format"] = if settings["rerank_format"] == "chat_choice" {
        json!("scores")
    } else {
        json!("chat_choice")
    };
    for (source, body) in [
        (collection, &changed),
        (collection, &switched),
        (separate, settings),
    ] {
        assert_eq!(
            create(source, token, body)
                .header("Idempotency-Key", &key)
                .send()
                .await
                .unwrap()
                .status(),
            409
        );
    }
    assert_eq!(
        lookup(separate, token)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        missing
    );

    // A second authorized operator may reuse a key, but cannot adopt the receipt.
    sqlx::query("UPDATE principals SET kind='admin' WHERE id=$1")
        .bind(employee)
        .execute(store.postgres())
        .await
        .unwrap();
    assert_eq!(
        lookup(collection, &second)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        missing
    );
    let other = register(&second)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_ne!(other, receipt);
    assert_eq!(
        lookup(collection, &second)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        other
    );
    store
        .set_collection_grant(admin, collection, revision, employee, None)
        .await
        .unwrap();
    assert_eq!(lookup(collection, &second).await.unwrap().status(), 404);
    assert_eq!(register(&second).await.unwrap().status(), 404);
    assert_eq!(
        lookup(collection, token)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        receipt
    );
    (collection, request)
}
