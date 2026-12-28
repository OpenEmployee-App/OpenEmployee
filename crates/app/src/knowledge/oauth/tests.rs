use super::*;
use openemployee_store::NewSource;
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn browser_callback_stages_only_the_verified_personal_account(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example company", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let key = super::super::notion_tests::keyring();
    let endpoint = "https://www.googleapis.com/drive/v3";
    let connection = store
        .register_knowledge_source(
            &admin,
            NewSource {
                label: "Policies".into(),
                provider: "google.drive".into(),
                endpoint: endpoint.into(),
                index_credential: None,
            },
            None,
        )
        .await
        .unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let calls = requests.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let desk = "https://desk.company.test";
    let callback = format!("{desk}/api/v1/knowledge/oauth/google.drive/callback");
    let app=super::super::routes()
        .route("/token",post(move|axum::Form(fields):axum::Form<HashMap<String,String>>|{
            calls.fetch_add(1,Ordering::SeqCst);
            async move{
                assert_eq!(fields["code"],"one-use-fixture");
                assert_eq!(fields["client_secret"],"fixture-app-secret");
                assert_eq!(fields["code_verifier"].len(),64);
                Json(json!({"access_token":"fixture-personal-access","refresh_token":"fixture-renewal",
                    "token_type":"Bearer","expires_in":3600,"scope":"openid email https://www.googleapis.com/auth/drive.readonly"}))
            }
        }))
        .route("/v1/userinfo",get(|headers:HeaderMap|async move{
            assert_eq!(headers[header::AUTHORIZATION],"Bearer fixture-personal-access");
            Json(json!({"sub":"account-72","hd":"company.test","email":"user@company.test","email_verified":true}))
        }))
        .layer(Extension(ProviderTransport{fixture:origin.clone()}))
        .layer(Extension(CredentialKey(Some(key.clone())))).with_state(store.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let base = format!("{origin}/api/v1/knowledge/sources/{connection}/oauth");
    let registration = json!({"provider":"google.drive","endpoint":endpoint,"client_id":"desk","tenant":"company.test",
        "client_secret":"fixture-app-secret","redirect_uri":callback});
    let registered: Value = http
        .put(&base)
        .bearer_auth(&token)
        .json(&registration)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let begin = |page: &str| {
        http.post(format!("{base}/start"))
            .bearer_auth(&token)
            .header(header::ORIGIN, page)
            .json(&registered)
            .send()
    };
    assert_eq!(begin(desk).await.unwrap().status(), StatusCode::FORBIDDEN);
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        begin("https://another.company.test")
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let start = begin(desk).await.unwrap().error_for_status().unwrap();
    let cookie = start.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(cookie.contains("Secure; HttpOnly; SameSite=Lax"));
    let started: Value = start.json().await.unwrap();
    let url = url::Url::parse(started["url"].as_str().unwrap()).unwrap();
    assert_eq!(url.host_str(), Some("accounts.google.com"));
    let state = url.query_pairs().find(|p| p.0 == "state").unwrap().1;
    let target = format!(
        "{origin}/api/v1/knowledge/oauth/google.drive/callback?state={state}&code=one-use-fixture"
    );
    let accept = || {
        http.get(&target)
            .header(header::COOKIE, cookie.split(';').next().unwrap())
            .send()
    };
    let failed = http.get(&target).send().await.unwrap();
    assert_eq!(
        failed.headers()[header::LOCATION],
        "/api/v1/knowledge/oauth/incomplete"
    );
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    let ok = accept().await.unwrap();
    assert_eq!(
        ok.headers()[header::LOCATION],
        "/api/v1/knowledge/oauth/complete"
    );
    assert_eq!(ok.headers()[header::REFERRER_POLICY], "no-referrer");
    assert_eq!(
        accept().await.unwrap().headers()[header::LOCATION],
        "/api/v1/knowledge/oauth/incomplete"
    );
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    let review: Value = http
        .get(&base)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(review["state"], "review");
    assert_eq!(review["subject"], "account-72");
    assert_eq!(review["account_label"], "user@company.test");
    assert!(!review.to_string().contains("fixture-"));
    assert!(store.source_access(&admin, connection, None).await.is_err());
    let confirm = || {
        http.post(format!("{base}/confirm"))
            .bearer_auth(&token)
            .json(&json!({"flow":started["flow"]}))
            .send()
    };
    assert_eq!(confirm().await.unwrap().status(), StatusCode::OK);
    assert_eq!(confirm().await.unwrap().status(), StatusCode::FORBIDDEN);
    let permit = store.source_access(&admin, connection, None).await.unwrap();
    assert_eq!(
        permit.credential(Some(&key)).unwrap().as_str(),
        "fixture-personal-access"
    );
    crate::backup::pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    let gone: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT 1 FROM knowledge_oauth_grants WHERE refresh_secret IS NOT NULL)
        AND NOT EXISTS(SELECT 1 FROM knowledge_identities WHERE revoked_at IS NULL)
        AND NOT EXISTS(SELECT 1 FROM knowledge_oauth_flows)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(gone);
    server.abort();
}
