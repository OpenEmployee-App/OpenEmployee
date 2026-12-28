use super::*;
use axum::{
    Json, Router,
    extract::{OriginalUri, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Redirect, Response},
    routing::any,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

const TENANT: &str = "36df208d-48c8-4cb5-b9fc-09a0a7a1a6b6";
const USER: &str = "e58d36e2-0fdb-4dcb-b6ba-515fd67b2463";
const DOMAIN: &str = "company.test";
const ALL: [&str; 4] = ["google.drive", "google.gmail", "microsoft.graph", "linear"];

struct Setup {
    name: &'static str,
    callback: String,
    secret: String,
    verifier: String,
    state: String,
}

fn random() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

impl Setup {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            callback: format!("https://desk.company.test/api/v1/knowledge/oauth/{name}/callback"),
            secret: random(),
            verifier: random(),
            state: random(),
        }
    }
    fn config(&self) -> Config<'_> {
        Config {
            provider: self.name,
            endpoint: match self.name {
                "google.drive" => "https://www.googleapis.com/drive/v3",
                "google.gmail" => "https://gmail.googleapis.com/gmail/v1",
                "microsoft.graph" => "https://graph.microsoft.com/v1.0",
                "linear" => "https://api.linear.app",
                _ => unreachable!(),
            },
            tenant: if self.name.starts_with("google.") {
                DOMAIN
            } else {
                TENANT
            },
            client_id: "fixture-client",
            client_secret: &self.secret,
            redirect_uri: &self.callback,
        }
    }
}

#[test]
fn request_pins_origin_callback_proof_and_minimal_scope() {
    for name in ALL {
        let setup = Setup::new(name);
        let mut config = setup.config();
        config.validate().unwrap();
        let login = Url::parse(&config.authorize(&setup.state, &setup.verifier).unwrap()).unwrap();
        let expected = match name {
            "google.drive" | "google.gmail" => GOOGLE_LOGIN.into(),
            "microsoft.graph" => {
                format!("https://login.microsoftonline.com/{TENANT}/oauth2/v2.0/authorize")
            }
            "linear" => "https://linear.app/oauth/authorize".into(),
            _ => unreachable!(),
        };
        assert_eq!(&login[..url::Position::AfterPath], expected);
        let args: HashMap<_, _> = login.query_pairs().into_owned().collect();
        assert_eq!(args["response_type"], "code");
        assert_eq!(args["redirect_uri"], setup.callback);
        assert_eq!(args["state"], setup.state);
        assert_eq!(args["code_challenge_method"], "S256");
        assert_eq!(
            args["code_challenge"],
            URL_SAFE_NO_PAD.encode(Sha256::digest(setup.verifier.as_bytes()))
        );
        assert!(
            !login.as_str().contains(&setup.verifier) && !login.as_str().contains(&setup.secret)
        );
        let scopes = config.scopes().unwrap();
        assert_eq!(args["scope"], scopes.join(" "));
        match name {
            "google.drive" | "google.gmail" => {
                assert_eq!(args["access_type"], "offline");
                assert_eq!(args["hd"], DOMAIN);
                assert_eq!(args["include_granted_scopes"], "false");
                assert_eq!(
                    scopes,
                    [
                        "openid",
                        "email",
                        if name == "google.drive" {
                            DRIVE_READ
                        } else {
                            GMAIL_READ
                        }
                    ]
                );
            }
            "microsoft.graph" => assert_eq!(scopes, ["User.Read", "Mail.Read", "offline_access"]),
            "linear" => {
                assert_eq!(scopes, ["read"]);
                assert_eq!(args["actor"], "user");
            }
            _ => unreachable!(),
        }
        assert!(config.authorize(&setup.state, &setup.state).is_err());
        assert!(config.authorize("short", &setup.verifier).is_err());
        config.tenant = "common";
        assert!(config.validate().is_err());
        config = setup.config();
        config.endpoint = "https://wrong.company.test/v1.0";
        assert!(config.validate().is_err());
        let wrong_callback = format!("{}?company=other", setup.callback);
        config = setup.config();
        config.redirect_uri = &wrong_callback;
        assert!(config.validate().is_err());
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Ok,
    WrongTenant,
    WrongSubject,
    BadLabel,
    NoLabel,
    UnverifiedMail,
    NoScope,
    ReadWithdrawn,
    ExtraScope,
    WrongScope,
    MissingRenewal,
    ReusedRenewal,
    Redirect,
    IdentityRedirect,
    Outage,
    Huge,
    Chunked,
    BadAuth,
    BadTime,
    NoWorkspace,
    AppActor,
    Partial,
    Multiple,
}

struct ProviderFixture {
    setup: Setup,
    scenario: Scenario,
    access: String,
    refresh: String,
    previous: String,
    code: String,
    seen: Mutex<Vec<String>>,
}

impl ProviderFixture {
    fn new(name: &'static str, scenario: Scenario) -> Arc<Self> {
        Arc::new(Self {
            setup: Setup::new(name),
            scenario,
            access: random(),
            refresh: random(),
            previous: random(),
            code: random(),
            seen: Mutex::new(Vec::new()),
        })
    }
    fn calls(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

async fn handle(
    State(f): State<Arc<ProviderFixture>>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let s = f.scenario;
    let cfg = f.setup.config();
    let path = uri.path();
    f.seen.lock().unwrap().push(path.to_owned());
    if path.ends_with("/token") {
        assert_eq!(method, Method::POST);
        assert!(uri.query().is_none() && headers.get(header::AUTHORIZATION).is_none());
        assert_eq!(
            headers[header::CONTENT_TYPE],
            "application/x-www-form-urlencoded"
        );
        let fields: HashMap<_, _> = url::form_urlencoded::parse(&body).into_owned().collect();
        assert!(fields["client_secret"] == f.setup.secret && fields["client_id"] == cfg.client_id);
        let renewing = fields["grant_type"] == "refresh_token";
        if renewing {
            assert!(fields["refresh_token"] == f.previous);
            assert!(!fields.contains_key("code") && !fields.contains_key("code_verifier"));
        } else {
            assert_eq!(fields["grant_type"], "authorization_code");
            assert!(fields["code"] == f.code && fields["code_verifier"] == f.setup.verifier);
            assert_eq!(fields["redirect_uri"], f.setup.callback);
        }
        match s {
            Scenario::Redirect => return Redirect::temporary("/unexpected").into_response(),
            Scenario::Outage => {
                return (StatusCode::SERVICE_UNAVAILABLE, f.setup.secret.clone()).into_response();
            }
            Scenario::Huge => {
                return Json(json!({"access_token":"x".repeat(BODY_LIMIT+1)})).into_response();
            }
            Scenario::Chunked => {
                let stream = async_stream::stream! {
                    yield Ok::<_, std::io::Error>(Bytes::from(vec![b' '; BODY_LIMIT]));
                    yield Ok(Bytes::from_static(b"{}"));
                };
                return (
                    [(header::CONTENT_TYPE, "application/json")],
                    axum::body::Body::from_stream(stream),
                )
                    .into_response();
            }
            _ => {}
        }
        let scopes = match f.setup.name {
            "google.drive" => format!("openid {GOOGLE_EMAIL} {DRIVE_READ}"),
            "google.gmail" => format!("{GMAIL_READ} email openid"),
            "microsoft.graph" => {
                assert_eq!(fields["scope"], "User.Read Mail.Read offline_access");
                "https://graph.microsoft.com/Mail.Read User.Read".into()
            }
            "linear" => "read".into(),
            _ => unreachable!(),
        };
        let mut reply = json!({"access_token": f.access, "refresh_token":f.refresh,
            "expires_in":3600,"scope":scopes,"token_type":"Bearer"});
        if (renewing && f.setup.name.starts_with("google.")) || s == Scenario::MissingRenewal {
            reply.as_object_mut().unwrap().remove("refresh_token");
        }
        match s {
            Scenario::ReadWithdrawn if renewing => {
                reply["scope"] = json!(match f.setup.name {
                    "google.drive" | "google.gmail" => "openid email",
                    "microsoft.graph" => "User.Read",
                    "linear" => "",
                    _ => unreachable!(),
                });
            }
            Scenario::ReadWithdrawn => reply["refresh_token"] = json!(f.previous),
            Scenario::NoScope => {
                reply.as_object_mut().unwrap().remove("scope");
            }
            Scenario::ExtraScope => reply["scope"] = json!(format!("{scopes} write")),
            Scenario::WrongScope => reply["scope"] = json!("profile"),
            Scenario::ReusedRenewal => reply["refresh_token"] = json!(f.previous),
            Scenario::BadAuth => reply["token_type"] = json!("other"),
            Scenario::BadTime => reply["expires_in"] = json!(-1),
            _ => {}
        }
        return Json(reply).into_response();
    }
    assert!(headers[header::AUTHORIZATION].to_str().unwrap() == format!("Bearer {}", f.access));
    if s == Scenario::IdentityRedirect {
        return Redirect::temporary("/unexpected").into_response();
    }
    let tenant = if s == Scenario::WrongTenant {
        USER
    } else {
        TENANT
    };
    let user = if s == Scenario::WrongSubject {
        TENANT
    } else {
        USER
    };
    let mailbox = match s {
        Scenario::BadLabel => Some("<invalid>@company.test"),
        Scenario::NoLabel => None,
        _ => Some("casey+desk@company.test"),
    };
    match path {
        "/v1/userinfo" => {
            assert_eq!(method, Method::GET);
            let mut reply = json!({"sub":user,"hd":if s==Scenario::WrongTenant{"other.test"}else{DOMAIN},
                "email":mailbox,"email_verified":s!=Scenario::UnverifiedMail});
            if s == Scenario::NoWorkspace {
                reply.as_object_mut().unwrap().remove("hd");
            }
            Json(reply).into_response()
        }
        "/v1.0/me" => {
            assert_eq!(method, Method::GET);
            assert_eq!(uri.query(), Some("$select=id,userPrincipalName"));
            Json(json!({"id":user,"userPrincipalName":mailbox})).into_response()
        }
        "/v1.0/organization" => {
            assert_eq!(method, Method::GET);
            assert_eq!(uri.query(), Some("$select=id"));
            let mut members = vec![json!({"id":tenant})];
            if s == Scenario::Multiple {
                members.push(json!({"id":USER}));
            }
            Json(json!({"value":members})).into_response()
        }
        "/graphql" => {
            assert_eq!(method, Method::POST);
            let request: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                request["query"],
                "query CurrentMember { viewer { id email active app isMe organization { id } } }"
            );
            let mut result = json!({"data":{"viewer":{"id":user,"email":mailbox,"isMe":true,"active":true,
                "app":s==Scenario::AppActor,"organization":{"id":tenant}}}});
            if s == Scenario::Partial {
                result["errors"] = json!([{"message":"partial"}]);
            }
            Json(result).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn serve(f: Arc<ProviderFixture>) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let routes = Router::new().fallback(any(handle)).with_state(f);
    let server = tokio::spawn(async move {
        axum::serve(listener, routes).await.unwrap();
    });
    (base, server)
}

#[tokio::test]
async fn exchange_and_refresh_check_the_same_account_on_every_grant() {
    for name in ALL {
        let f = ProviderFixture::new(name, Scenario::Ok);
        let (base, server) = serve(f.clone()).await;
        let cfg = f.setup.config();
        let result = cfg
            .exchange_at(&f.code, &f.setup.verifier, &base)
            .await
            .unwrap();
        assert_eq!(result.subject, USER);
        assert_eq!(
            result.account_label.as_deref(),
            Some("casey+desk@company.test")
        );
        assert!(
            result.access_token.as_str() == f.access && result.refresh_token.as_str() == f.refresh
        );
        assert!((3500..=3600).contains(&(result.expires_at - Utc::now()).num_seconds()));
        let updated = cfg.refresh_at(&f.previous, USER, &base).await.unwrap();
        assert!(
            updated.refresh_token.as_str()
                == if name.starts_with("google.") {
                    &f.previous
                } else {
                    &f.refresh
                }
        );
        let expected: Vec<String> = match name {
            "google.drive" | "google.gmail" => vec!["/token".into(), "/v1/userinfo".into()],
            "microsoft.graph" => vec![
                format!("/{TENANT}/oauth2/v2.0/token"),
                "/v1.0/me".into(),
                "/v1.0/organization".into(),
            ],
            "linear" => vec!["/oauth/token".into(), "/graphql".into()],
            _ => unreachable!(),
        };
        assert_eq!(f.calls(), [expected.clone(), expected].concat());
        server.abort();
    }
}

#[tokio::test]
async fn renewal_without_read_permission_stops_before_account_lookup() {
    for name in ALL {
        let f = ProviderFixture::new(name, Scenario::ReadWithdrawn);
        let (base, server) = serve(f.clone()).await;
        let cfg = f.setup.config();
        let initial = cfg
            .exchange_at(&f.code, &f.setup.verifier, &base)
            .await
            .unwrap();
        let before = f.calls();
        let result = cfg
            .refresh_at(&initial.refresh_token, &initial.subject, &base)
            .await;
        assert!(matches!(result, Err(Error::Denied)), "{name}");
        assert_eq!(&f.calls()[before.len()..], &before[..1], "{name}");
        server.abort();
    }
}

#[tokio::test]
async fn refused_or_ambiguous_grants_never_issue_credentials_or_retry() {
    use Scenario::*;
    for name in ALL {
        for mode in [
            WrongTenant,
            WrongSubject,
            NoScope,
            ExtraScope,
            WrongScope,
            MissingRenewal,
            Redirect,
            IdentityRedirect,
            Outage,
            Huge,
            Chunked,
            BadAuth,
            BadTime,
        ] {
            let f = ProviderFixture::new(name, mode);
            let (base, server) = serve(f.clone()).await;
            let cfg = f.setup.config();
            let denied = if mode == WrongSubject {
                cfg.refresh_at(&f.previous, USER, &base).await
            } else {
                cfg.exchange_at(&f.code, &f.setup.verifier, &base).await
            };
            assert!(matches!(denied, Err(Error::Denied)));
            assert_eq!(
                f.calls().iter().filter(|s| s.ends_with("/token")).count(),
                1
            );
            if mode == IdentityRedirect {
                assert_eq!(f.calls().len(), 2);
            } else if !matches!(mode, WrongTenant | WrongSubject) {
                assert_eq!(f.calls().len(), 1);
            }
            server.abort();
        }
    }
    for (name, mode) in [
        ("google.drive", NoWorkspace),
        ("google.gmail", UnverifiedMail),
        ("linear", AppActor),
        ("linear", Partial),
        ("microsoft.graph", Multiple),
        ("microsoft.graph", MissingRenewal),
        ("linear", MissingRenewal),
        ("microsoft.graph", ReusedRenewal),
        ("linear", ReusedRenewal),
    ] {
        let f = ProviderFixture::new(name, mode);
        let (base, server) = serve(f.clone()).await;
        assert!(matches!(
            f.setup.config().refresh_at(&f.previous, USER, &base).await,
            Err(Error::Denied)
        ));
        server.abort();
    }
}

#[tokio::test]
async fn unusable_labels_do_not_identify_or_switch_accounts() {
    for name in ALL {
        for mode in [Scenario::NoLabel, Scenario::BadLabel] {
            let f = ProviderFixture::new(name, mode);
            let (base, server) = serve(f.clone()).await;
            let updated = f
                .setup
                .config()
                .refresh_at(&f.previous, USER, &base)
                .await
                .unwrap();
            assert_eq!(updated.subject, USER);
            assert!(updated.account_label.is_none());
            server.abort();
        }
    }
}

#[test]
fn scope_aliases_cannot_change_the_resource_or_add_rights() {
    assert!(
        Provider::Graph
            .check_scopes("https%3A%2F%2Fgraph.microsoft.com%2Fmail.read User.Read")
            .is_ok()
    );
    assert!(
        Provider::Graph
            .check_scopes("https://other.example.test/Mail.Read User.Read")
            .is_err()
    );
    assert!(
        Provider::Graph
            .check_scopes("Mail.ReadWrite User.Read")
            .is_err()
    );
    assert!(
        Provider::Graph
            .check_scopes("Mail.Read User.Read User.Read")
            .is_err()
    );
    assert!(
        Provider::Drive
            .check_scopes(&format!("openid email {GMAIL_READ}"))
            .is_err()
    );
    assert!(
        Provider::Gmail
            .check_scopes(&format!("openid email {GMAIL_READ} {DRIVE_READ}"))
            .is_err()
    );
}

#[tokio::test]
async fn unsupported_configurations_stop_before_transport() {
    let setup = Setup::new("google.drive");
    let mut cfg = setup.config();
    cfg.endpoint = "http://127.0.0.1:1";
    assert!(matches!(
        cfg.exchange("code", &setup.verifier).await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        cfg.refresh("refresh", USER).await,
        Err(Error::Invalid(_))
    ));
    let cfg = setup.config();
    assert!(
        cfg.exchange_at("code", &setup.verifier, "https://wrong.company.test")
            .await
            .is_err()
    );
}
