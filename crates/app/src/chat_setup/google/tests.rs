use super::*;
use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, Method, Uri},
    routing::any,
};
use clap::Parser;
use std::{
    collections::VecDeque,
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    sync::{Arc, Mutex},
};
use uuid::Uuid;

#[derive(Parser)]
struct Cli {
    #[command(flatten)]
    args: Args,
}

fn cli(extra: &[&str]) -> std::result::Result<Args, clap::Error> {
    Cli::try_parse_from(
        [
            "google",
            "--project-number",
            "123456789012",
            "--display-name",
            "Queue Desk",
            "--description",
            "Private reviewer workspace",
            "--addon-endpoint",
            "https://chat.example.org/workspace",
        ]
        .into_iter()
        .chain(extra.iter().copied()),
    )
    .map(|c| c.args)
}

struct Account(PathBuf);
impl Account {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("oe-google-{}", Uuid::new_v4()));
        let mut f = File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        writeln!(f, "fixture-only").unwrap();
        Self(path)
    }
}
impl Drop for Account {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct Call {
    method: Method,
    path: String,
    body: Bytes,
    authenticated: bool,
}
struct Service {
    root: String,
    account: Account,
    calls: Arc<Mutex<Vec<Call>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Service {
    async fn new(replies: Vec<(StatusCode, Value)>) -> Self {
        let queue = Arc::new(Mutex::new(VecDeque::from(replies)));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let events = calls.clone();
        let app = Router::new().fallback(any(
            move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
                let events = events.clone();
                let queue = queue.clone();
                async move {
                    events.lock().unwrap().push(Call {
                        method,
                        path: uri.to_string(),
                        body,
                        authenticated: headers
                            .get(header::AUTHORIZATION)
                            .is_some_and(|v| v == "Bearer fixture-only"),
                    });
                    let (status, data) = queue
                        .lock()
                        .unwrap()
                        .pop_front()
                        .unwrap_or((StatusCode::IM_A_TEAPOT, Value::Null));
                    (
                        status,
                        [(header::LOCATION, "/not-the-endpoint")],
                        axum::Json(data),
                    )
                }
            },
        ));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}/v1", socket.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        Self {
            root,
            account: Account::new(),
            calls,
            server,
        }
    }

    fn apply(&self) -> Args {
        let mut args = cli(&[]).unwrap();
        args.apply_sha256 = Some(Plan::new(&args, &self.root).unwrap().sha256);
        args.user_access_token_file = Some(self.account.0.clone());
        args
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.server.abort()
    }
}

fn staged() -> Value {
    json!({
        "name":"projects/123456789012/chatAppConfig",
        "description":"Private reviewer workspace",
        "displayName":"Queue Desk",
        "state":"DISABLED",
        "interactiveFeatureConfig":{
            "connectionConfig":{"httpEndpointConfig":{"commonUrl":"https://chat.example.org/workspace"}}
        }
    })
}

#[tokio::test]
async fn preview_is_offline_and_confirmation_binds_the_exact_request() {
    let native =
        "https://desk.example.org/api/v1/ingress/google-chat/11111111-1111-4111-a111-111111111111";
    assert_eq!(endpoint(native).unwrap(), native);
    assert!(endpoint(&format!("{native}?url=x")).is_err());
    assert!(endpoint(&format!("{native}/")).is_err());
    let dry = cli(&[]).unwrap();
    let plan = execute(dry, ROOT).await.unwrap();
    assert_eq!(plan["body"], staged());
    assert_eq!(
        plan["url"],
        "https://gsuiteaddons.googleapis.com/v1/projects/123456789012/chatAppConfig?updateMask=displayName,description,state,interactiveFeatureConfig"
    );
    assert_eq!(
        plan["apply_sha256"],
        "159c4240a4ab07548d1a9ca6865e50223edff39766dc5b80ffefca03a8d2dcf5"
    );
    assert!(cli(&["--check"]).is_err());
    assert!(cli(&["--user-access-token-file", "unused"]).is_err());
    assert!(
        cli(&[
            "--apply-sha256",
            "bad",
            "--user-access-token-file",
            "unused",
            "--check"
        ])
        .is_err()
    );

    let mock = Service::new(vec![]).await;
    execute(cli(&[]).unwrap(), &mock.root).await.unwrap();
    let mut changed = mock.apply();
    changed.addon_endpoint = "https://new.example.org/handler".into();
    let err = execute(changed, &mock.root).await.unwrap_err();
    assert!(err.to_string().contains("confirmation differs"));
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[test]
fn setup_rejects_incompatible_endpoints_identifiers_and_public_token_files() {
    for bad in [
        "http://example.org/endpoint",
        "https://u:p@example.org/path",
        "https://example.org/path?key=never",
        "https://example.org/#secret",
        "https://host.example.org/api/v1/ingress/teams/123",
        "https://host.example.org/api/v1/ingress/slack/123/cards",
        "https://127.0.0.1/private",
        "https://host.example.org/%2Fapi",
    ] {
        assert!(endpoint(bad).is_err());
    }
    let mut invalid = cli(&[]).unwrap();
    invalid.project_number = "not-a-number".into();
    assert!(Plan::new(&invalid, ROOT).is_err());
    let account = Account::new();
    fs::set_permissions(&account.0, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(authorization(&account.0).is_err());
    fs::set_permissions(&account.0, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&account.0, b"{\"type\":\"service_account\"}").unwrap();
    assert!(authorization(&account.0).is_err());
}

#[tokio::test]
async fn patch_uses_exact_preview_and_full_reads_then_repeat_is_a_noop() {
    let service = Service::new(vec![
        (
            StatusCode::OK,
            json!({"name":"projects/123456789012/chatAppConfig"}),
        ),
        (StatusCode::OK, staged()),
        (StatusCode::OK, staged()),
        (StatusCode::OK, staged()),
    ])
    .await;
    let result = execute(service.apply(), &service.root).await.unwrap();
    assert_eq!(result["status"], "staged_verified");
    assert_eq!(
        execute(service.apply(), &service.root).await.unwrap()["status"],
        "already_staged"
    );
    let calls = service.calls.lock().unwrap();
    assert_eq!(calls.len(), 4);
    assert!(calls.iter().all(|c| c.authenticated));
    for i in [0, 2, 3] {
        assert_eq!(calls[i].method, Method::GET);
        assert_eq!(
            calls[i].path,
            "/v1/projects/123456789012/chatAppConfig?view=FULL"
        );
    }
    let patch = &calls[1];
    assert_eq!(patch.method, Method::PATCH);
    assert_eq!(
        patch.path,
        "/v1/projects/123456789012/chatAppConfig?updateMask=displayName,description,state,interactiveFeatureConfig"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&patch.body).unwrap(),
        staged()
    );
    assert_eq!(
        hex::encode(
            Sha256::new()
                .chain_update(format!(
                    "PATCH http://{}{}\n",
                    service
                        .root
                        .strip_prefix("http://")
                        .unwrap()
                        .trim_end_matches("/v1"),
                    patch.path
                ))
                .chain_update(&patch.body)
                .finalize()
        ),
        result["plan_sha256"]
    );
    assert!(!result.to_string().contains("fixture-only"));
}

#[tokio::test]
async fn check_and_different_existing_configuration_never_write_or_echo() {
    let mut existing = staged();
    existing["interactiveFeatureConfig"]["allowlistedTestingPrincipals"] =
        json!(["private@example.org"]);
    let service = Service::new(vec![
        (StatusCode::OK, existing.clone()),
        (StatusCode::OK, existing),
    ])
    .await;
    let check = cli(&[
        "--check",
        "--user-access-token-file",
        service.account.0.to_str().unwrap(),
    ])
    .unwrap();
    let observed = execute(check, &service.root).await.unwrap();
    assert_eq!(observed["status"], "different_configuration");
    assert!(!observed.to_string().contains("private@example.org"));
    let err = execute(service.apply(), &service.root).await.unwrap_err();
    assert!(!err.to_string().contains("private@example.org"));
    let calls = service.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|r| r.method == Method::GET));
}

#[tokio::test]
async fn no_write_on_read_error_redirect_or_wrong_resource() {
    for (status, body) in [
        (StatusCode::FORBIDDEN, json!({"error":"private-marker"})),
        (StatusCode::TEMPORARY_REDIRECT, json!({})),
        (StatusCode::OK, json!({"name":"projects/987/chatAppConfig"})),
        (StatusCode::OK, Value::Null),
    ] {
        let service = Service::new(vec![(status, body)]).await;
        let err = execute(service.apply(), &service.root).await.unwrap_err();
        assert!(!err.to_string().contains("private-marker"));
        assert_eq!(service.calls.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn uncertain_patch_requires_readback_with_no_redirect_or_repeat() {
    let mut wrong_state = staged();
    wrong_state["state"] = json!("ACTIVE");
    let mut broader = staged();
    broader["interactiveFeatureConfig"]["agenticConfig"] = json!({"isAgentic":true});
    let mut defaults = staged();
    defaults["interactiveFeatureConfig"]["supportsMultiuserSpaces"] = json!(false);
    defaults["interactiveFeatureConfig"]["allowlistedTestingPrincipals"] = json!([]);
    for (status, after, observed) in [
        (StatusCode::BAD_GATEWAY, defaults, true),
        (StatusCode::TEMPORARY_REDIRECT, json!({}), false),
        (StatusCode::OK, wrong_state, false),
        (StatusCode::OK, broader, false),
    ] {
        let service = Service::new(vec![
            (StatusCode::OK, json!({})),
            (status, json!({"message":"private-marker"})),
            (StatusCode::OK, after),
        ])
        .await;
        let result = execute(service.apply(), &service.root).await;
        if observed {
            assert_eq!(
                result.unwrap()["status"],
                "staged_observed_after_unconfirmed_patch"
            );
        } else {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("unconfirmed"));
            assert!(!error.contains("private-marker"));
        }
        let calls = service.calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[1].method, Method::PATCH);
        assert_eq!(calls[2].method, Method::GET);
    }
}
