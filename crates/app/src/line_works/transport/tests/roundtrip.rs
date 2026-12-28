use super::*;
use crate::{api::CredentialKey, line_works::verify::step};
use axum::Extension;
use openemployee_store::{Keyring, Store};
use std::{io::Write, os::unix::fs::OpenOptionsExt};
use uuid::Uuid;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_signed_delivery_waits_for_current_directory_evidence(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seed = store.seed_fixture().await.unwrap();
    let who = store.authenticate(&seed.admin_token).await.unwrap();
    let person = store.add_employee(&who, "Alex").await.unwrap().id;
    let employee = store.employee_session(&who, person).await.unwrap();
    let seat = seed.seats[0];
    store.set_requester(&who, seat, person, true).await.unwrap();
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Arc::new(Keyring::load(&path).unwrap());
    std::fs::remove_file(path).unwrap();
    let app = crate::chat_setup::routes()
        .layer(Extension(CredentialKey(Some(key.clone()))))
        .with_state(store.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = |path: &str| {
        http.post(format!("{base}/chat-setup/{path}"))
            .bearer_auth(&seed.admin_token)
    };
    let id = Uuid::new_v4();
    let plan = json!({"id":id,"label":"Handoff","origin":"https://desk.example.org","domain_id":DOMAIN,"bot_id":BOT});
    let preview: Value = post("line-works/preview")
        .json(&plan)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let callback = format!("https://desk.example.org/api/v1/ingress/line-works/{id}");
    assert_eq!(preview["review"]["audience"], callback);
    let input =
        json!({"plan":plan,"digest":preview["digest"],"bot_secret":SECRET,"read_token":TOKEN});
    let denied = http
        .post(format!("{base}/chat-setup/line-works"))
        .bearer_auth(&employee)
        .json(&input)
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 403);
    let registered = post("line-works")
        .json(&input)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!registered.contains(TOKEN) && !registered.contains(SECRET));
    let route =
        json!({"connection":id,"actor":ACTOR,"conversation":ACTOR,"employee":person,"seat":seat});
    let review: Value = post("intake/preview")
        .json(&route)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    post("intake")
        .json(&json!({"route":route,"digest":review["digest"]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let mut provider = Provider::default();
    provider.bot["callbackUrl"] = json!(callback);
    let upstream = provider.serve().await;
    let mut data = event();
    data["issuedTime"] = json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true));
    let body = data.to_string();
    let url = format!("{base}/ingress/line-works/{id}");
    assert_eq!(
        http.post(&url).json(&data).send().await.unwrap().status(),
        401
    );
    let send = || {
        http.post(&url)
            .headers(signed(body.as_bytes()))
            .body(body.clone())
            .send()
    };
    for _ in 0..2 {
        let response = send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert!(response.bytes().await.unwrap().is_empty());
    }
    assert!(upstream.calls.lock().unwrap().is_empty());
    let count = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM intake WHERE connection=$1")
            .bind(id)
            .fetch_one(&pool)
    };
    assert_eq!(count().await.unwrap(), 0);
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    assert!(step(&restarted, &key, Some(&upstream.base)).await.unwrap());
    assert_eq!(upstream.calls.lock().unwrap().len(), 5);
    assert_eq!(count().await.unwrap(), 1);
    assert_eq!(send().await.unwrap().status(), 200);
    assert!(!step(&restarted, &key, Some(&upstream.base)).await.unwrap());
    let status: Value = http
        .get(format!("{base}/chat-setup/line-works"))
        .bearer_auth(&seed.admin_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["items"][0]["received"], 1);
    assert!(!status.to_string().contains(TOKEN) && !status.to_string().contains(SECRET));
    server.abort();
}
