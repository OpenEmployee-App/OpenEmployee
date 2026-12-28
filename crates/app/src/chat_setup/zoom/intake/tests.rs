use super::*;
use ring::hmac;
use std::{io::Write, os::unix::fs::OpenOptionsExt, sync::Arc};

const SECRET: &str = "fixture-zoom-signing-secret";
const USER: &str = "Employee_A";
const JID: &str = "employee_a@xmpp.zoom.us";

fn signed(body: &[u8], timestamp: i64) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, SECRET.as_bytes());
    let mut bytes = format!("v0:{timestamp}:").into_bytes();
    bytes.extend_from_slice(body);
    format!("v0={}", hex::encode(hmac::sign(&key, &bytes).as_ref()))
}

fn message(timestamp: i64) -> Value {
    let mut msg: Value = serde_json::from_str(include_str!("fixtures/direct.json")).unwrap();
    msg["payload"]["timestamp"] = json!(timestamp);
    msg
}

#[test]
fn verifies_exact_raw_bytes_and_one_fresh_header_of_each_kind() {
    let bytes = include_bytes!("fixtures/direct.json");
    let stamp = 1770000000;
    let signature = signed(bytes, stamp);
    let mut headers = HeaderMap::new();
    headers.insert("x-zm-request-timestamp", stamp.to_string().parse().unwrap());
    headers.insert("x-zm-signature", signature.parse().unwrap());
    let authentic = |headers: &HeaderMap, body: &[u8], now: i64| {
        verify(headers, body, SECRET, now * 1000).is_some()
    };
    assert!(authentic(&headers, bytes, stamp));
    assert!(!authentic(&headers, bytes, stamp + 301));
    assert!(!authentic(&headers, bytes, stamp - 301));
    assert!(!authentic(
        &headers,
        &serde_json::to_vec(&message(1770000000123)).unwrap(),
        stamp
    ));
    assert!(verify(&headers, bytes, "wrong-secret", stamp * 1000).is_none());
    let mut duplicate = headers.clone();
    duplicate.append("x-zm-request-timestamp", stamp.to_string().parse().unwrap());
    assert!(!authentic(&duplicate, bytes, stamp));
    headers.append("x-zm-signature", signature.parse().unwrap());
    assert!(!authentic(&headers, bytes, stamp));
}

#[test]
fn only_the_exact_personal_destination_and_reviewed_app_are_eligible() {
    let now = 1770000000123;
    let allowed = |msg: Value| {
        let Event::Command { payload, .. } = serde_json::from_value(msg).unwrap() else {
            panic!("wrong event type")
        };
        payload.eligible("Demo_Account", "deskbot@xmpp.zoom.us", now)
    };
    assert!(allowed(message(now)));
    for (key, value) in [
        ("accountId", json!("outside")),
        ("robotJid", json!("otherbot@xmpp.zoom.us")),
        ("userId", json!("other")),
        ("userJid", json!("other@xmpp.zoom.us")),
        ("toJid", json!("other@xmpp.zoom.us")),
        ("toJid", json!("team@conference.xmpp.zoom.us")),
        ("channelName", json!("Shared room")),
        ("userStatus", json!("unauthorized")),
        ("timestamp", json!(now - 300001)),
        ("timestamp", json!(now + 300001)),
    ] {
        let mut msg = message(now);
        msg["payload"][key] = value;
        assert!(!allowed(msg), "{key}");
    }
    let mut msg = message(now);
    for key in ["userJid", "toJid"] {
        msg["payload"][key] = json!("deskbot@xmpp.zoom.us");
    }
    msg["payload"]["userId"] = json!("deskbot");
    assert!(!allowed(msg));
}

fn keyring() -> Arc<openemployee_store::Keyring> {
    use openemployee_store::Keyring;
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut f = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    f.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Arc::new(Keyring::load(&path).unwrap());
    std::fs::remove_file(path).unwrap();
    key
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn signed_challenge_and_duplicate_private_command_cross_the_authenticated_setup_routes(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seed = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seed.admin_token).await.unwrap();
    let employee = store.add_employee(&admin, "Pat").await.unwrap().id;
    let employee_token = store.employee_session(&admin, employee).await.unwrap();
    let seat = seed.seats[0];
    store
        .set_requester(&admin, seat, employee, true)
        .await
        .unwrap();
    let router = crate::chat_setup::api::routes_with_client(None)
        .layer(Extension(CredentialKey(Some(keyring()))))
        .with_state(store.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let root = format!("{base}/api/v1/chat-setup");
    let post = |path: &str| {
        http.post(format!("{root}/{path}"))
            .bearer_auth(&seed.admin_token)
    };
    let id = Uuid::new_v4();
    let plan = json!({"id":id,"team_id":null,"label":"Queue Desk","origin":"https://desk.example.org",
        "account_id":"Demo_Account","bot_jid":"deskbot@xmpp.zoom.us"});
    let preview: Value = post("zoom/preview")
        .json(&plan)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        preview["review"]["audience"],
        format!("https://desk.example.org/api/v1/ingress/zoom-chat/{id}")
    );
    let setup = json!({"plan":plan,"digest":preview["digest"],"webhook_secret":SECRET});
    assert_eq!(
        http.post(format!("{root}/zoom"))
            .bearer_auth(employee_token)
            .json(&setup)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let saved = post("zoom")
        .json(&setup)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(!saved.text().await.unwrap().contains(SECRET));
    let route =
        json!({"connection":id,"actor":USER,"conversation":JID,"employee":employee,"seat":seat});
    let link: Value = post("intake/preview")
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
        .json(&json!({"route":route,"digest":link["digest"]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let url = format!("{base}/api/v1/ingress/zoom-chat/{id}");
    let now = Utc::now().timestamp_millis();
    let send = |event: Value, stamp: i64| {
        let body = serde_json::to_vec(&event).unwrap();
        http.post(&url)
            .header("x-zm-request-timestamp", stamp.to_string())
            .header("x-zm-signature", signed(&body, stamp))
            .header("content-type", "application/json")
            .body(body)
            .send()
    };
    let stamp = now / 1000;
    let mut challenge: Value =
        serde_json::from_str(include_str!("fixtures/challenge.json")).unwrap();
    challenge["event_ts"] = json!(now);
    assert_eq!(
        http.post(&url)
            .json(&challenge)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let verified: Value = send(challenge, stamp)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let expected = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, SECRET.as_bytes()),
        b"synthetic-validation-token",
    );
    assert_eq!(
        verified,
        json!({"plainToken":"synthetic-validation-token","encryptedToken":hex::encode(expected.as_ref())})
    );
    let mut group = message(now);
    group["payload"]["toJid"] = json!("team@conference.xmpp.zoom.us");
    assert_eq!(send(group, stamp).await.unwrap().status(), 200);
    assert_eq!(send(message(now), stamp - 999).await.unwrap().status(), 401);
    let count = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM intake WHERE provider='zoom_chat' AND connection=$1",
        )
        .bind(id)
        .fetch_one(&pool)
    };
    assert_eq!(count().await.unwrap(), 0);
    let mut retry = message(now);
    retry["payload"]["userName"] = json!("Display name changed");
    retry["payload"]["triggerId"] = json!("another-transient-id");
    retry["event_ts"] = json!(now + 1);
    let (a, b) = tokio::join!(send(message(now), stamp), send(retry, stamp + 1));
    for code in [a.unwrap(), b.unwrap()] {
        assert_eq!(code.status(), 200);
        assert!(code.bytes().await.unwrap().is_empty());
    }
    assert_eq!(count().await.unwrap(), 1);
    let mut conflict = message(now);
    conflict["payload"]["cmd"] = json!("A different instruction.");
    assert_eq!(send(conflict, stamp).await.unwrap().status(), 409);
    store
        .set_requester(&admin, seat, employee, false)
        .await
        .unwrap();
    assert_eq!(send(message(now + 1), stamp).await.unwrap().status(), 200);
    assert_eq!(count().await.unwrap(), 1);
    task.abort();
}
