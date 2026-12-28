use super::*;
use hmac::{Hmac, KeyInit, Mac};
use openemployee_store::{Keyring, NewSource, SelectSource};
use sha2::Sha256;
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const SECRET: &str = "test-only-source-notification-secret";

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn knowledge_notifications_bind_exact_receiver_and_refresh_from_the_provider(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Company", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let employee = store.add_employee(&admin, "Reader").await.unwrap();
    let person = store.employee_session(&admin, employee.id).await.unwrap();
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Arc::new(Keyring::load(&path).unwrap());
    std::fs::remove_file(path).unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let calls = reads.clone();
    let app = super::super::routes()
        .route(
            "/repos/company/project/issues",
            get(move |headers: HeaderMap| {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    assert_eq!(headers[header::AUTHORIZATION], "Bearer index-only");
                    if n == 1 {
                        return Json(vec![]);
                    }
                    Json(vec![crate::knowledge::repository_tests::github_row(
                        &headers,
                        "company/project",
                        json!({
                            "number":17,"state":"open","title":"Work item","body":"Company note",
                            "updated_at":"2026-01-10T10:00:00Z"
                        }),
                    )])
                }
            }),
        )
        .route(
            "/repos/company/project/issues/17",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers[header::AUTHORIZATION], "Bearer index-only");
                StatusCode::NOT_FOUND
            }),
        )
        .layer(Extension(CredentialKey(Some(key.clone()))))
        .with_state(store.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let id = store
        .register_knowledge_source(
            &admin,
            NewSource {
                label: "Project".into(),
                provider: "github.issues".into(),
                endpoint: format!("{host}/repos/company/project"),
                index_credential: Some("index-only".into()),
            },
            Some(&key),
        )
        .await
        .unwrap();
    let collection = store
        .select_source(
            &admin,
            id,
            SelectSource {
                external_id: "issues".into(),
                label: "Issues".into(),
                synchronized: true,
            },
        )
        .await
        .unwrap();
    assert!(super::super::poll(&store, &key).await.unwrap());
    assert_eq!(
        store.sync_status(&admin, collection).await.unwrap().indexed,
        1
    );
    let url = format!("{host}/api/v1/knowledge/sources/{id}/notifications");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let register = |actor: &str, revision: i64, secret: &str| {
        client
            .put(&url)
            .bearer_auth(actor)
            .json(&json!({"source":"repo-123","revision":revision,"secret":secret}))
            .send()
    };
    assert_eq!(
        register(&person, 0, SECRET).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        register(&token, 0, "short").await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let config: Value = register(&token, 0, SECRET)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let subscription = config["subscription"].as_str().unwrap();
    assert_eq!(config["revision"], 1);
    assert!(!config.to_string().contains(SECRET));
    assert_eq!(
        register(&token, 0, SECRET).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        client
            .get(&url)
            .bearer_auth(&person)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let body = json!({"provider":"github.issues","source":"repo-123","collection":"issues",
        "delivery":"event-1","kind":"withdrawn"});
    let now = Utc::now().timestamp();
    let sign = |receiver: &str, at: i64, payload: &Value, secret: &str| {
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(format!("oe-knowledge-v1\n{id}\n{receiver}\n{at}\n{payload}").as_bytes());
        client
            .post(format!("{url}/{receiver}"))
            .header("X-OpenEmployee-Timestamp", at.to_string())
            .header(
                "X-OpenEmployee-Signature",
                hex::encode(mac.finalize().into_bytes()),
            )
            .body(payload.to_string())
    };
    let signed = || sign(subscription, now, &body, SECRET);
    for invalid in [
        client
            .post(format!("{url}/{subscription}"))
            .bearer_auth(&token)
            .json(&body),
        signed().header("X-OpenEmployee-Signature", "00".repeat(32)),
        signed().header("X-OpenEmployee-Timestamp", now.to_string()),
        signed().body(format!("{body}\n")),
        sign(subscription, now - 600, &body, SECRET),
        sign(subscription, now + 600, &body, SECRET),
        sign(subscription, now, &body, "another secret"),
        sign(&Uuid::new_v4().to_string(), now, &body, SECRET),
    ] {
        assert_eq!(
            invalid.send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        signed()
            .body("x".repeat(8193))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    for (field, value) in [
        ("source", "wrong repo"),
        ("collection", "other"),
        ("provider", "dropbox"),
    ] {
        let mut forged = body.clone();
        forged[field] = json!(value);
        assert_eq!(
            sign(subscription, now, &forged, SECRET)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let mut injected = body.clone();
    injected["grant"] = json!({"principal":"admin"});
    assert_eq!(
        sign(subscription, now, &injected, SECRET)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert!(
        !store
            .sync_status(&admin, collection)
            .await
            .unwrap()
            .refresh_required
    );
    assert_eq!(
        signed().send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    let held = store.sync_status(&admin, collection).await.unwrap();
    assert!(held.refresh_required);
    assert_eq!(held.indexed, 1);
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(
        signed().send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    let mut altered = body.clone();
    altered["kind"] = json!("changed");
    assert_eq!(
        sign(subscription, now, &altered, SECRET)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE knowledge_sync SET due_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    assert!(super::super::poll(&store, &key).await.unwrap());
    let blocked = store.sync_status(&admin, collection).await.unwrap();
    assert_eq!(
        (blocked.state.as_str(), blocked.indexed, blocked.removed),
        ("missing", 1, 0)
    );
    assert!(blocked.refresh_required);
    assert_eq!(
        signed().send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        store.sync_status(&admin, collection).await.unwrap().due_at,
        blocked.due_at
    );
    sqlx::query("UPDATE knowledge_sync SET due_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    assert!(super::super::poll(&store, &key).await.unwrap());
    let current = store.sync_status(&admin, collection).await.unwrap();
    assert_eq!((current.indexed, current.removed), (1, 0));
    assert!(!current.refresh_required);
    assert_eq!(reads.load(Ordering::SeqCst), 3);
    let status = client.get(&url).bearer_auth(&token).send().await.unwrap();
    assert_eq!(status.headers()[header::CACHE_CONTROL], "private, no-store");
    let status: Value = status.json().await.unwrap();
    assert!(status["last_received_at"].is_string());
    let replacement = "replacement-test-secret-with-over-32-bytes";
    let second: Value = register(&token, 1, replacement)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let rotated = second["subscription"].as_str().unwrap();
    assert_ne!(subscription, rotated);
    assert_eq!(
        signed().send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        sign(rotated, now, &body, SECRET)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        sign(rotated, now, &body, replacement)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert!(
        !store
            .sync_status(&admin, collection)
            .await
            .unwrap()
            .refresh_required
    );
    let disable = |revision| {
        client
            .delete(format!("{url}?revision={revision}"))
            .bearer_auth(&token)
            .send()
    };
    assert_eq!(disable(1).await.unwrap().status(), StatusCode::CONFLICT);
    assert_eq!(disable(2).await.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(
        sign(rotated, now, &body, replacement)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    server.abort();
}
