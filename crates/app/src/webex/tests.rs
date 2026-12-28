use super::*;
use axum::{
    Json, Router,
    extract::Request,
    http::{HeaderValue, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::{net::TcpListener, task::JoinHandle};

const BINDING: Binding<'static> = Binding {
    org_id: "company",
    webhook_id: "registration",
    bot_id: "bot-person",
};
const TOKEN: &str = "synthetic-bot";
const SECRET: &str = "synthetic-notification-key";

fn event() -> Value {
    json!({
        "resource":"messages","event":"created","id":"registration",
        "createdBy":"bot-person","orgId":"webhook-owner","actorId":"worker",
        "status":"active","ownedBy":"creator",
        "data":{"id":"post","roomId":"space","personId":"worker",
                "created":Utc::now(),"text":"ignored notification text"}
    })
}

fn signed(body: &[u8]) -> HeaderMap {
    use ring::hmac;
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, SECRET.as_bytes());
    let digest = hex::encode(hmac::sign(&key, body).as_ref());
    let mut headers = HeaderMap::new();
    headers.insert("X-Spark-Signature", digest.parse().unwrap());
    headers
}

fn bot() -> Value {
    json!({"id":"bot-person","type":"bot","orgId":"webhook-owner"})
}

fn message(event: &Value) -> Value {
    let mut msg = event["data"].clone();
    msg["roomType"] = json!("direct");
    msg["text"] = json!("Confirm my delivery.");
    msg
}

fn person() -> Value {
    json!({"id":"worker","type":"person","orgId":"company"})
}

struct Mock {
    base: String,
    server: JoinHandle<()>,
    paths: Arc<Mutex<Vec<String>>>,
}

impl Drop for Mock {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Mock {
    async fn serve(replies: Vec<Response>) -> Self {
        let responses = Arc::new(Mutex::new(replies.into_iter()));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let captured = paths.clone();
        let app = Router::new().fallback(move |request: Request| {
            let replies = responses.clone();
            let paths = captured.clone();
            async move {
                assert_eq!(request.method(), "GET");
                assert_eq!(request.headers()[AUTHORIZATION], format!("Bearer {TOKEN}"));
                paths.lock().unwrap().push(request.uri().to_string());
                replies
                    .lock()
                    .unwrap()
                    .next()
                    .unwrap_or_else(|| StatusCode::GONE.into_response())
            }
        });
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", socket.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        Self {
            base,
            server,
            paths,
        }
    }

    async fn json(replies: &[Value]) -> Self {
        Self::serve(replies.iter().map(|v| Json(v).into_response()).collect()).await
    }

    async fn receive(&self, event: &Value) -> Result<Message, Error> {
        let body = serde_json::to_vec(event).unwrap();
        verify_at(BINDING, TOKEN, SECRET, &signed(&body), &body, &self.base).await
    }
}

#[test]
fn verify_raw_legacy_and_modern_signatures_without_downgrade() {
    let mut headers = HeaderMap::new();
    // RFC 2202 case 2; the paired header example is from Cisco's Webhooks Guide.
    headers.insert(
        "X-Spark-Signature",
        HeaderValue::from_static("effcdf6ae5eb2fa2d27416d5f184df9c259a7c79"),
    );
    let body = b"what do ya want for nothing?";
    signature::verify(&headers, "Jefe", body).unwrap();
    headers.insert(
        "X-Webex-Signature",
        HeaderValue::from_static(concat!(
            "SHA-256=c7eeb9578693c5d55a7cdd25c515eec86a8416b47e68c67147f0dd6ad1398e76, ",
            "SHA-512=261a573b95238d6c46906578453f400f232ff43e19e7500cb0d3062dd620c5e0",
            "018049b1d66586eccbf5436d56434ce2bd2f341f6a5605bb11ba5c1afc0e2407"
        )),
    );
    assert_eq!(
        signature::verify(&headers, "Jefe", body),
        Err(Error::Signature)
    );
    let example = br#"{"example":"webhook"}"#;
    signature::verify(&headers, "example-secret", example).unwrap();
    assert_eq!(
        signature::verify(&headers, "example-secret", b"{ \"example\":\"webhook\"}"),
        Err(Error::Signature)
    );
    headers.append("X-Webex-Signature", "SHA-256=bad".parse().unwrap());
    assert_eq!(
        signature::verify(&headers, "example-secret", example),
        Err(Error::Signature)
    );
}

#[tokio::test]
async fn operator_and_delivery_both_check_the_bots_person_id() {
    let e = event();
    let mock = Mock::json(&[bot(), bot(), message(&e), person()]).await;
    assert_eq!(bot_id_at(TOKEN, &mock.base).await.unwrap(), BINDING.bot_id);
    let m = mock.receive(&e).await.unwrap();
    assert_eq!(m.actor, "worker");
    assert_eq!(m.conversation, "space");
    assert_eq!(m.id, "post");
    assert_eq!(m.text, "Confirm my delivery.");
    assert_eq!(
        *mock.paths.lock().unwrap(),
        [
            "/v1/people/me",
            "/v1/people/me",
            "/v1/messages/post",
            "/v1/people/worker"
        ]
    );
    let mock = Mock::json(&[person(), json!({"id":"other","type":"bot"})]).await;
    assert_eq!(bot_id_at(TOKEN, &mock.base).await, Err(Error::Denied));
    assert!(matches!(mock.receive(&e).await, Err(Error::Denied)));
    assert_eq!(mock.paths.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn invalid_or_misdirected_notifications_make_no_requests() {
    let mock = Mock::json(&[]).await;
    for (pointer, value) in [
        ("/id", json!("another")),
        ("/resource", json!("rooms")),
        ("/event", json!("updated")),
        ("/event", json!("deleted")),
        ("/actorId", json!("different")),
        ("/createdBy", json!("other-bot")),
        ("/ownedBy", json!("org")),
        ("/status", json!("inactive")),
        ("/data/personId", json!("different")),
        ("/data/id", json!("../unexpected")),
        ("/data/roomId", json!("")),
        (
            "/data/created",
            json!(Utc::now() - chrono::Duration::minutes(11)),
        ),
        (
            "/data/created",
            json!(Utc::now() + chrono::Duration::minutes(2)),
        ),
    ] {
        let mut bad = event();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(matches!(
            mock.receive(&bad).await,
            Err(Error::Denied | Error::Invalid)
        ));
    }
    let mut echoed = event();
    echoed["data"]["personId"] = json!("bot-person");
    echoed["actorId"] = json!("bot-person");
    assert!(matches!(mock.receive(&echoed).await, Err(Error::Denied)));
    let mut group = event();
    group["data"]["roomType"] = json!("group");
    assert!(matches!(mock.receive(&group).await, Err(Error::Denied)));
    let raw = serde_json::to_vec(&event()).unwrap();
    let mut headers = signed(&raw);
    headers.append("X-Spark-Signature", "another".parse().unwrap());
    for invalid in [HeaderMap::new(), headers, signed(b"not the same body")] {
        assert!(matches!(
            verify_at(BINDING, TOKEN, SECRET, &invalid, &raw, &mock.base).await,
            Err(Error::Signature)
        ));
    }
    assert!(mock.paths.lock().unwrap().is_empty());
}

#[tokio::test]
async fn read_back_requires_an_unedited_plain_message_in_the_same_dm() {
    let e = event();
    for (key, value) in [
        ("personId", json!("someone")),
        ("id", json!("not-this")),
        ("roomId", json!("other")),
        ("roomType", json!("group")),
        ("roomType", Value::Null),
        ("toPersonId", json!("other")),
        ("updated", json!(Utc::now())),
        ("created", json!(Utc::now() - chrono::Duration::minutes(1))),
        ("deleted", json!(Utc::now())),
        ("isDeleted", json!(true)),
        ("isVoiceClip", json!(true)),
        ("text", json!("  ")),
        ("text", json!("a".repeat(16385))),
        ("text", json!("bad\u{0}")),
        ("files", json!(["https://example.invalid/unused"])),
        ("attachments", json!([{}])),
    ] {
        let mut msg = message(&e);
        msg[key] = value;
        let mock = Mock::json(&[bot(), msg]).await;
        assert!(
            matches!(mock.receive(&e).await, Err(Error::Denied)),
            "{key}"
        );
        assert_eq!(mock.paths.lock().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn actor_must_be_a_human_in_the_selected_organization() {
    let e = event();
    for (key, value) in [
        ("id", json!("other")),
        ("type", json!("appuser")),
        ("type", json!("system")),
        ("type", json!("bot")),
        ("type", Value::Null),
        ("orgId", Value::Null),
        ("orgId", json!("webhook-owner")),
        ("loginEnabled", json!(false)),
        ("loginEnabled", json!("false")),
        ("invitePending", json!("true")),
        ("invitePending", json!(true)),
        ("status", json!("pending")),
    ] {
        let mut actor = person();
        actor[key] = value;
        let mock = Mock::json(&[bot(), message(&e), actor]).await;
        assert!(
            matches!(mock.receive(&e).await, Err(Error::Denied)),
            "{key}"
        );
        assert_eq!(mock.paths.lock().unwrap().len(), 3);
    }
}

#[tokio::test]
async fn provider_failures_are_bounded_and_do_not_leak_or_follow_redirects() {
    for reply in [
        (
            StatusCode::TEMPORARY_REDIRECT,
            [("location", "/v1/people/elsewhere")],
        )
            .into_response(),
        (StatusCode::TOO_MANY_REQUESTS, "private failure").into_response(),
        (StatusCode::BAD_GATEWAY, "private failure").into_response(),
        Json(json!({"type":"bot","id":"ok","extra":"x".repeat(130 * 1024)})).into_response(),
        "not JSON".into_response(),
    ] {
        let mock = Mock::serve(vec![reply, Json(bot()).into_response()]).await;
        assert_eq!(bot_id_at(TOKEN, &mock.base).await, Err(Error::Unavailable));
        assert_eq!(*mock.paths.lock().unwrap(), ["/v1/people/me"]);
    }
    let mock = Mock::serve(vec![
        Json(bot()).into_response(),
        StatusCode::NOT_FOUND.into_response(),
    ])
    .await;
    assert!(matches!(mock.receive(&event()).await, Err(Error::Denied)));
    assert_eq!(mock.paths.lock().unwrap().len(), 2);
}
