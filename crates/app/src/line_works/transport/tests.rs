use super::*;
use axum::{
    Json, Router,
    http::{Method, Uri},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
mod roundtrip;

const BOT: u64 = 2000001;
const DOMAIN: u64 = 10000001;
const ACTOR: &str = "staff-R7";
const CALLBACK: &str = "https://desk.example.org/api/v1/ingress/line-works/abc";
const SECRET: &str = "synthetic-bot-secret";
const TOKEN: &str = "synthetic-reader";
const STAMP: &str = "2026-12-13T01:02:03.456Z";

fn event() -> Value {
    json!({
        "type":"message", "issuedTime": STAMP,
        "source":{"userId":ACTOR, "domainId":DOMAIN},
        "content":{"type":"text", "text":"Read today's handoff"}
    })
}

fn signed(body: &[u8]) -> HeaderMap {
    use ::hmac::{Hmac, KeyInit, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
    mac.update(body);
    let mut headers = HeaderMap::new();
    headers.insert(
        "content-type",
        "application/json; charset=UTF-8".parse().unwrap(),
    );
    headers.insert("x-works-botid", BOT.into());
    headers.insert(
        "x-works-signature",
        STANDARD
            .encode(mac.finalize().into_bytes())
            .parse()
            .unwrap(),
    );
    headers
}

fn at(delta_ms: i64) -> DateTime<Utc> {
    STAMP.parse::<DateTime<Utc>>().unwrap() + chrono::Duration::milliseconds(delta_ms)
}

fn parse(body: &[u8]) -> Option<Message> {
    authenticate(&signed(body), body, SECRET, BOT, DOMAIN, at(0))
}

#[test]
fn signature_binds_original_bytes_and_requires_single_pinned_headers() {
    let body = serde_json::to_vec_pretty(&event()).unwrap();
    let headers = signed(&body);
    let valid = |headers: &HeaderMap, body: &[u8], secret, now| {
        authenticate(headers, body, secret, BOT, DOMAIN, now)
    };
    let message = valid(&headers, &body, SECRET, at(300_000)).unwrap();
    assert_eq!(message.actor, ACTOR);
    assert_eq!(message.text, "Read today's handoff");
    assert_eq!(message.issued_ms, at(0).timestamp_millis());
    assert!(valid(&headers, &body, SECRET, at(-300_000)).is_some());
    for offset in [-300_001, 300_001] {
        assert!(valid(&headers, &body, SECRET, at(offset)).is_none());
    }
    assert!(valid(&headers, event().to_string().as_bytes(), SECRET, at(0)).is_none());
    assert!(valid(&headers, &body, "wrong-secret", at(0)).is_none());
    for (name, value) in [
        ("x-works-botid", "2000002"),
        ("x-works-signature", "invalid"),
        ("content-type", "text/plain"),
    ] {
        let mut changed = headers.clone();
        changed.append(name, headers[name].clone());
        assert!(valid(&changed, &body, SECRET, at(0)).is_none());
        changed.insert(name, value.parse().unwrap());
        assert!(valid(&changed, &body, SECRET, at(0)).is_none());
        changed.remove(name);
        assert!(valid(&changed, &body, SECRET, at(0)).is_none());
    }
}

#[test]
fn only_unambiguous_fresh_private_plain_text_qualifies() {
    for (pointer, value) in [
        ("/type", json!("begin")),
        ("/type", json!("postback")),
        ("/source/domainId", json!(DOMAIN + 1)),
        ("/source/domainId", json!("10000001")),
        ("/source/userId", json!("me")),
        ("/source/userId", json!(BOT.to_string())),
        ("/source/userId", json!("me@example.org")),
        ("/source/userId", json!("externalKey:staff")),
        ("/source/userId", json!("../admin")),
        ("/content/type", json!("file")),
        ("/content/text", json!("  ")),
        ("/content/text", json!("one\ntwo")),
        ("/content/text", json!("a".repeat(221))),
        ("/issuedTime", json!("2026-12-13T01:02:03.4567Z")),
        ("/issuedTime", json!("2026-12-13T01:02:03.456+00:00")),
    ] {
        let mut data = event();
        *data.pointer_mut(pointer).unwrap() = value;
        assert!(parse(data.to_string().as_bytes()).is_none(), "{pointer}");
    }
    for (part, name, value) in [
        ("source", "channelId", json!("room")),
        ("source", "channelId", Value::Null),
        ("source", "channelId", json!("")),
        ("content", "postback", Value::Null),
        ("content", "postback", json!("action")),
        ("source", "isGuest", json!(true)),
    ] {
        let mut data = event();
        data[part][name] = value;
        assert!(parse(data.to_string().as_bytes()).is_none(), "{name}");
    }
    let duplicate = event()
        .to_string()
        .replace("\"userId\":", "\"userId\":\"different\",\"userId\":");
    assert!(parse(duplicate.as_bytes()).is_none());
    let mut data = event();
    data["content"]["text"] = json!("\u{4e95}".repeat(220));
    assert!(parse(data.to_string().as_bytes()).is_some());
    let oversized = format!("{}{data}", " ".repeat(16 * 1024));
    assert!(parse(oversized.as_bytes()).is_none());
}

#[derive(Clone)]
struct Provider {
    bot: Value,
    domains: Value,
    members: Value,
    next: Value,
    user: Value,
}

impl Default for Provider {
    fn default() -> Self {
        Self {
            bot: json!({"botId":BOT,"allowDomains":[DOMAIN],"enableCallback":true,
                "enableGroupJoin":false,"channelEvents":["message"],"callbackEvents":["text"],
                "callbackUrl":CALLBACK,"botName":"Operations"}),
            domains: json!({"domains":[{"domainId":DOMAIN,"visible":false,"allowToSelectedMember":true}]}),
            members: json!({"members":["staff-Q3"],"responseMetaData":{"nextCursor":"a+/="}}),
            next: json!({"members":[ACTOR],"responseMetaData":{}}),
            user: json!({"userId":ACTOR,"domainId":DOMAIN,"isPending":false,
                "isAwaiting":false,"isSuspended":false,"isDeleted":false,
                "leaveOfAbsence":{"isLeaveOfAbsence":false},
                "organizations":[{"domainId":DOMAIN,"primary":true}]}),
        }
    }
}

struct Server {
    base: String,
    calls: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    async fn new(handler: impl Fn(&str) -> Response + Send + Sync + 'static) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let record = calls.clone();
        let handler = Arc::new(handler);
        let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap| {
            let handler = handler.clone();
            let record = record.clone();
            async move {
                assert_eq!(method, Method::GET);
                assert_eq!(headers[header::AUTHORIZATION], format!("Bearer {TOKEN}"));
                record.lock().unwrap().push(uri.to_string());
                handler(&uri.to_string())
            }
        });
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { base, calls, task }
    }

    async fn result(&self) -> Option<bool> {
        check_at(&self.base, TOKEN, BOT, DOMAIN, CALLBACK, ACTOR).await
    }
}

impl Provider {
    async fn serve(self) -> Server {
        Server::new(move |path| {
            let data = match path {
                "/v1.0/bots/2000001" => &self.bot,
                "/v1.0/bots/2000001/domains?count=100" => &self.domains,
                "/v1.0/bots/2000001/domains/10000001/members?count=100" => &self.members,
                "/v1.0/bots/2000001/domains/10000001/members?count=100&cursor=a%2B%2F%3D" => {
                    &self.next
                }
                "/v1.0/users/staff-R7" => &self.user,
                _ => panic!("unexpected read"),
            };
            Json(data.clone()).into_response()
        })
        .await
    }
}

#[tokio::test]
async fn both_visibility_settings_require_explicit_current_access() {
    for visible in [true, false] {
        let mut data = Provider::default();
        data.domains["domains"][0]["visible"] = json!(visible);
        let server = data.serve().await;
        assert_eq!(server.result().await, Some(true));
        assert_eq!(server.calls.lock().unwrap().len(), 5);
    }
}

#[tokio::test]
async fn a_changed_bot_or_broader_registration_cannot_authorize() {
    for (key, value) in [
        ("botId", json!(BOT + 1)),
        ("enableGroupJoin", json!(true)),
        ("enableCallback", json!(false)),
        ("allowDomains", json!([DOMAIN, DOMAIN + 1])),
        (
            "callbackUrl",
            json!("https://elsewhere.example.org/callback"),
        ),
        ("channelEvents", json!(["message", "postback"])),
        ("callbackEvents", json!(["text", "image"])),
    ] {
        let mut data = Provider::default();
        data.bot[key] = value;
        let server = data.serve().await;
        assert_eq!(server.result().await, Some(false), "{key}");
        assert_eq!(server.calls.lock().unwrap().len(), 1);
    }
    for domains in [
        json!({"domains":[]}),
        json!({"domains":[{"domainId":DOMAIN+1,"visible":false,"allowToSelectedMember":true}]}),
        json!({"domains":[{"domainId":DOMAIN,"visible":false,"allowToSelectedMember":false}]}),
        json!({"domains":[{"domainId":DOMAIN,"visible":false,"allowToSelectedMember":true}],
            "responseMetaData":{"nextCursor":"more"}}),
    ] {
        let server = Provider {
            domains,
            ..Default::default()
        }
        .serve()
        .await;
        assert_eq!(server.result().await, Some(false));
        assert_eq!(server.calls.lock().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn an_early_member_match_cannot_hide_inconsistent_or_incomplete_pages() {
    for next in [
        json!({"members":[ACTOR]}),
        json!({"members":["All users"]}),
        json!({"members":"All users"}),
        json!({"members":["another"],"responseMetaData":{"nextCursor":"a+/="}}),
        json!({"members":[],"responseMetaData":{"nextCursor":""}}),
        json!({"members":[],"responseMetaData":{"nextCursor":null}}),
        json!({"members":[],"continuation":"hidden"}),
    ] {
        let mut data = Provider {
            next,
            ..Default::default()
        };
        data.members["members"] = json!([ACTOR]);
        let server = data.serve().await;
        assert_eq!(server.result().await, Some(false));
        assert_eq!(server.calls.lock().unwrap().len(), 4);
    }
    let server = Provider {
        next: json!({"members":["another"]}),
        ..Default::default()
    }
    .serve()
    .await;
    assert_eq!(server.result().await, Some(false));
    assert_eq!(server.calls.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn directory_identity_and_active_primary_membership_must_be_current() {
    for (key, value) in [
        ("userId", json!("staff-r7")),
        ("domainId", json!(DOMAIN + 1)),
        ("isSuspended", json!(true)),
        ("isAwaiting", json!(true)),
        ("isDeleted", json!(true)),
        ("isPending", json!(true)),
        ("isDeleted", Value::Null),
        ("isBot", json!(true)),
        ("isGuest", json!(true)),
        ("isExternal", json!(true)),
        ("isServiceAccount", json!(true)),
        ("leaveOfAbsence", json!({"isLeaveOfAbsence":true})),
        ("leaveOfAbsence", json!({})),
        ("leaveOfAbsence", Value::Null),
        ("organizations", json!([])),
        (
            "organizations",
            json!([{"domainId":DOMAIN,"primary":false},{"domainId":DOMAIN+1,"primary":true}]),
        ),
        (
            "organizations",
            json!([{"domainId":DOMAIN,"primary":true},{"domainId":DOMAIN+1,"primary":true}]),
        ),
    ] {
        let mut data = Provider::default();
        data.user[key] = value;
        let server = data.serve().await;
        assert_eq!(server.result().await, Some(false), "{key}");
        assert_eq!(server.calls.lock().unwrap().len(), 5);
    }
}

#[tokio::test]
async fn transient_failures_are_distinct_from_denials_and_never_retried_here() {
    for (status, expected) in [
        (401, None),
        (408, None),
        (429, None),
        (503, None),
        (403, Some(false)),
        (404, Some(false)),
    ] {
        let server =
            Server::new(move |_| StatusCode::from_u16(status).unwrap().into_response()).await;
        assert_eq!(server.result().await, expected, "{status}");
        assert_eq!(server.calls.lock().unwrap().len(), 1);
    }
    let redirect_target = Server::new(|_| StatusCode::OK.into_response()).await;
    let url = redirect_target.base.clone();
    let source =
        Server::new(move |_| axum::response::Redirect::temporary(&url).into_response()).await;
    assert_eq!(source.result().await, Some(false));
    assert!(redirect_target.calls.lock().unwrap().is_empty());
    let mut oversized = Provider::default();
    oversized.bot["description"] = json!("x".repeat(MAX_REPLY));
    let large = oversized.serve().await;
    assert_eq!(large.result().await, Some(false));
    assert_eq!(large.calls.lock().unwrap().len(), 1);
    let wrong_type = Server::new(|_| Provider::default().bot.to_string().into_response()).await;
    assert_eq!(wrong_type.result().await, Some(false));
    assert_eq!(wrong_type.calls.lock().unwrap().len(), 1);
    let bad_json =
        Server::new(|_| ([(header::CONTENT_TYPE, "application/json")], "{").into_response()).await;
    assert_eq!(bad_json.result().await, Some(false));
}

#[tokio::test]
async fn loss_of_connection_never_counts_as_a_revoked_grant() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let disconnect = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        drop(socket);
    });
    assert_eq!(
        check_at(&base, TOKEN, BOT, DOMAIN, CALLBACK, ACTOR).await,
        None
    );
    disconnect.await.unwrap();
}

#[tokio::test]
async fn test_override_and_ambiguous_actors_are_rejected_before_lookup() {
    let server = Provider::default().serve().await;
    for actor in ["me", "2000001", "a@example.org", "externalKey:staff", "x/y"] {
        assert_eq!(
            check_at(&server.base, TOKEN, BOT, DOMAIN, CALLBACK, actor).await,
            Some(false)
        );
    }
    let other = format!("{}/elsewhere", server.base);
    assert_eq!(
        check_at(&other, TOKEN, BOT, DOMAIN, CALLBACK, ACTOR).await,
        Some(false)
    );
    assert!(server.calls.lock().unwrap().is_empty());
}
