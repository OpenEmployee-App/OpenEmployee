use super::super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn ownership_uses_the_authenticated_actor_and_rejects_pre_restore_offers(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Company", "Owner").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let publisher = store.add_employee(&owner, "Publisher").await.unwrap().id;
    let login = store.employee_session(&owner, publisher).await.unwrap();
    let id = store
        .create_collection(&owner, Uuid::new_v4(), "Service guidelines")
        .await
        .unwrap();
    store
        .set_collection_grant(
            &owner,
            id,
            1,
            publisher,
            Some(CollectionGrant {
                principal_id: publisher,
                can_publish: true,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    let app = routes().with_state(store.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/v1/knowledge/collections/{id}",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let path = format!("{base}/ownership");
    let status = |token: &str| client.get(&path).bearer_auth(token).send();
    let send = |token: &str, body: Value| client.post(&path).bearer_auth(token).json(&body).send();
    assert_eq!(
        client.get(&path).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let directory: Value = client
        .post(format!("{base}/directory"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let offer = |id| {
        json!({"action":"offer","generation":2,"id":id,"recipient":publisher,
        "selection":directory["items"][0]["selection"]})
    };
    let accept = |id| json!({"action":"accept","generation":2,"id":id});
    let before = Uuid::new_v4();
    let receipt = send(&token, offer(before))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        receipt.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert_eq!(receipt.json::<Value>().await.unwrap()["state"], "pending");
    let hidden = status(&login).await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(
        hidden,
        json!({"verified":false,"owned":false,"generation":2,"offer":null})
    );
    assert_eq!(
        send(&login, accept(before)).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&token, accept(before)).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let mut forged = accept(before);
    forged["actor"] = json!(publisher);
    assert_eq!(
        send(&token, forged).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    crate::backup::pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    assert_eq!(
        status(&login).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let token = store.recovery_session(owner.id()).await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let login = store.employee_session(&owner, publisher).await.unwrap();
    sqlx::query(
        "UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1 AND revoked_at IS NULL",
    )
    .bind(publisher)
    .execute(&pool)
    .await
    .unwrap();
    let hidden = status(&login).await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(
        hidden,
        json!({"verified":true,"owned":false,"generation":2,"offer":null})
    );
    assert_eq!(
        send(&login, accept(before)).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let fresh = Uuid::new_v4();
    // A new offer ID cannot reuse the directory selection from before restore.
    assert_eq!(
        send(&token, offer(fresh)).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let restored: Value = client
        .post(format!("{base}/directory"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut reviewed = offer(fresh);
    reviewed["selection"] = restored["items"][0]["selection"].clone();
    assert_ne!(reviewed, offer(fresh));
    send(&token, reviewed)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let view = status(&login).await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(view["offer"]["id"], json!(fresh));
    assert_eq!(view["offer"]["owner"]["name"], "Owner");
    let receipt = send(&login, accept(fresh))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(receipt["state"], "accepted");
    assert_eq!(receipt["generation"], 3);
    assert_eq!(
        status(&token).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(&login).await.unwrap().json::<Value>().await.unwrap()["owned"],
        true
    );
    server.abort();
}
