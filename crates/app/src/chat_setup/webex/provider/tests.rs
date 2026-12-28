use super::*;
use axum::{
    Router,
    body::Bytes,
    http::{Method, Uri},
    response::IntoResponse,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const TOKEN: &str = "fixture-webex-bot";
const ID: &str = "webhook_42";
const EXPECTED: Expected<'_> = Expected {
    name: "Queue desk",
    target_url: "https://office.example.org/api/v1/ingress/webex/123",
    secret: "synthetic-0123456789-abcdefghijklmnop",
};

fn hook() -> Value {
    json!({"id":ID,"name":EXPECTED.name,"targetUrl":EXPECTED.target_url,
        "secret":EXPECTED.secret,"resource":"messages","event":"created",
        "filter":"roomType=direct","status":"active","ownedBy":"creator"})
}

struct Fixture {
    items: Value,
    next: Option<String>,
    second: Value,
    detail: Value,
    post: StatusCode,
    detail_status: StatusCode,
    calls: Vec<(Method, String)>,
    posted: Option<Value>,
}

struct Site {
    base: String,
    state: Arc<Mutex<Fixture>>,
    server: tokio::task::JoinHandle<()>,
}

impl Site {
    async fn new() -> Self {
        let state = Arc::new(Mutex::new(Fixture {
            items: json!({"items":[]}),
            next: None,
            second: json!({"items":[]}),
            detail: hook(),
            post: StatusCode::OK,
            detail_status: StatusCode::OK,
            calls: vec![],
            posted: None,
        }));
        let remote = state.clone();
        let router = Router::new().fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
                let remote = remote.clone();
                async move {
                    let mut s = remote.lock().unwrap();
                    s.calls.push((method.clone(), uri.to_string()));
                    assert_eq!(headers[header::AUTHORIZATION], format!("Bearer {TOKEN}"));
                    let mut reply = match (&method, uri.path()) {
                        (&Method::GET, "/v1/webhooks") if uri.query().is_none() => {
                            let mut response = axum::Json(s.items.clone()).into_response();
                            if let Some(link) = &s.next {
                                response
                                    .headers_mut()
                                    .insert(header::LINK, link.parse().unwrap());
                            }
                            response
                        }
                        (&Method::GET, "/v1/webhooks") => {
                            axum::Json(s.second.clone()).into_response()
                        }
                        (&Method::GET, "/v1/webhooks/webhook_42") => {
                            (s.detail_status, axum::Json(s.detail.clone())).into_response()
                        }
                        (&Method::POST, "/v1/webhooks") => {
                            assert_eq!(headers[header::CONTENT_TYPE], "application/json");
                            s.posted = Some(serde_json::from_slice(&body).unwrap());
                            s.items = json!({"items":[hook()]});
                            (
                                s.post,
                                axum::Json(json!({"id":ID,"diagnostic":"private-marker"})),
                            )
                                .into_response()
                        }
                        _ => StatusCode::IM_A_TEAPOT.into_response(),
                    };
                    if reply.status().is_redirection() {
                        reply
                            .headers_mut()
                            .insert(header::LOCATION, "/leak".parse().unwrap());
                    }
                    reply
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            base,
            state,
            server,
        }
    }
    fn update(&self, change: impl FnOnce(&mut Fixture)) {
        change(&mut self.state.lock().unwrap())
    }
    async fn register(&self) -> Result<String> {
        register_at(TOKEN, &EXPECTED, &self.base).await
    }
    async fn reconcile(&self) -> Result<String> {
        reconcile_at(TOKEN, &EXPECTED, &self.base).await
    }
}
impl Drop for Site {
    fn drop(&mut self) {
        self.server.abort();
    }
}

#[tokio::test]
async fn registers_one_direct_only_creator_webhook_and_reads_it_back() {
    let site = Site::new().await;
    assert_eq!(site.register().await.unwrap(), ID);
    site.update(|s| {
        assert_eq!(
            s.posted.as_ref(),
            Some(&json!({
                "name":EXPECTED.name,"targetUrl":EXPECTED.target_url,
                "secret":EXPECTED.secret,"resource":"messages","event":"created",
                "filter":"roomType=direct",
            }))
        );
        assert_eq!(
            s.calls,
            vec![
                (Method::GET, "/v1/webhooks".into()),
                (Method::POST, "/v1/webhooks".into()),
                (Method::GET, format!("/v1/webhooks/{ID}")),
            ]
        );
    });
    assert_eq!(site.register().await, Err(Failure::Conflict));
    assert_eq!(site.reconcile().await.unwrap(), ID);
    site.update(|s| {
        assert_eq!(
            s.calls
                .iter()
                .filter(|(method, _)| method == Method::POST)
                .count(),
            1
        )
    });
}

#[tokio::test]
async fn unresolved_registration_can_only_be_confirmed_with_exact_read_only_proof() {
    let site = Site::new().await;
    assert_eq!(site.reconcile().await, Err(Failure::Unconfirmed));
    site.update(|s| s.post = StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(site.register().await, Err(Failure::Unconfirmed));
    site.update(|s| {
        assert_eq!(s.calls.len(), 3);
        s.calls.clear();
    });
    for (field, invalid) in [
        ("id", json!("elsewhere")),
        ("targetUrl", json!("https://other.example.org/hook")),
        ("name", json!("another")),
        ("secret", json!("wrong")),
        ("secret", Value::Null),
        ("filter", json!("roomType=group")),
        ("filter", json!("roomType=direct&hasFiles=true")),
        ("event", json!("all")),
        ("resource", json!("all")),
        ("status", json!("inactive")),
        ("ownedBy", json!("org")),
        ("ownedBy", Value::Null),
    ] {
        site.update(|s| {
            s.detail = hook();
            s.detail[field] = invalid;
        });
        assert_eq!(site.reconcile().await, Err(Failure::Unconfirmed), "{field}");
    }
    site.update(|s| s.detail = hook());
    assert_eq!(site.reconcile().await.unwrap(), ID);
    site.update(|s| assert!(s.calls.iter().all(|(m, _)| m == Method::GET)));
}

#[tokio::test]
async fn partial_matches_and_duplicates_are_conflicts_even_on_a_later_page() {
    let site = Site::new().await;
    let next = format!("<{}/v1/webhooks?cursor=second>; rel=\"next\"", site.base);
    let mut other_name = hook();
    other_name["name"] = json!("Other name");
    other_name["targetUrl"] =
        json!("https://OFFICE.example.org/api/v1/ingress/webex/123/?query=other");
    let mut other_address = hook();
    other_address["targetUrl"] = json!("https://other.example.org/hook");
    let mut duplicate = hook();
    duplicate["id"] = json!("webhook_duplicate");
    for entries in [
        vec![other_name],
        vec![other_address],
        vec![hook(), duplicate],
    ] {
        site.update(|s| {
            s.next = Some(next.clone());
            s.second = json!({"items":entries});
        });
        assert_eq!(site.register().await, Err(Failure::Conflict));
        assert_eq!(site.reconcile().await, Err(Failure::Conflict));
    }
    site.update(|s| {
        assert!(s.posted.is_none());
        assert_eq!(s.calls.len(), 12);
        s.second = json!({"items":[hook()]});
    });
    assert_eq!(site.reconcile().await.unwrap(), ID);
}

#[tokio::test]
async fn incomplete_listing_or_unsafe_pagination_cannot_trigger_a_write() {
    let site = Site::new().await;
    let next = format!("<{}/v1/webhooks?after=second>; rel=\"next\"", site.base);
    for link in [
        "not a link".into(),
        "<https://other.example.org/v1/webhooks?after=second>; rel=next".into(),
        format!("<{}/v1/people?after=second>; rel=next", site.base),
        format!("<{}/v1/webhooks?ownedBy=org>; rel=next", site.base),
        format!("{next}, {next}"),
    ] {
        site.update(|s| s.next = Some(link));
        assert_eq!(site.register().await, Err(Failure::Unavailable));
    }
    site.update(|s| {
        assert_eq!(s.calls.len(), 5);
        s.next = None;
    });
    for page in [
        json!({}),
        json!({"items":[],"next":"more"}),
        json!({"items":[{"id":"missing-fields"}]}),
        json!({"items":vec![hook();101]}),
        json!({"items":[],"padding":"p".repeat(512*1024)}),
    ] {
        site.update(|s| s.items = page);
        assert_eq!(site.register().await, Err(Failure::Unavailable));
        assert_eq!(site.reconcile().await, Err(Failure::Unconfirmed));
    }
    site.update(|s| assert!(s.posted.is_none()));
}

#[tokio::test]
async fn invalid_setup_never_contacts_webex() {
    let site = Site::new().await;
    for target_url in [
        "http://office.example.org/webex",
        "https://office.example.org/webex?token=value",
        "https://office.example.org/webex#fragment",
        "https://name@office.example.org/webex",
        "https://127.0.0.1/webex",
    ] {
        let bad = Expected {
            target_url,
            ..EXPECTED
        };
        assert_eq!(
            register_at(TOKEN, &bad, &site.base).await,
            Err(Failure::Invalid)
        );
    }
    let short = Expected {
        secret: "short",
        ..EXPECTED
    };
    assert_eq!(
        register_at(TOKEN, &short, &site.base).await,
        Err(Failure::Invalid)
    );
    assert_eq!(
        register_at("bad token", &EXPECTED, &site.base).await,
        Err(Failure::Invalid)
    );
    site.update(|s| assert!(s.calls.is_empty()));
}

#[tokio::test]
async fn failed_verification_after_create_is_uncertain_and_never_reposts() {
    for code in [
        StatusCode::OK,
        StatusCode::NOT_FOUND,
        StatusCode::TEMPORARY_REDIRECT,
    ] {
        let site = Site::new().await;
        site.update(|s| {
            s.detail_status = code;
            s.detail["secret"] = json!("********");
        });
        assert_eq!(site.register().await, Err(Failure::Unconfirmed));
        site.update(|s| {
            assert_eq!(s.calls.len(), 3);
            s.detail_status = StatusCode::OK;
            s.detail = hook();
        });
        assert_eq!(site.reconcile().await.unwrap(), ID);
        site.update(|s| {
            assert_eq!(
                s.calls
                    .iter()
                    .filter(|(method, _)| method == Method::POST)
                    .count(),
                1
            )
        });
    }
}
