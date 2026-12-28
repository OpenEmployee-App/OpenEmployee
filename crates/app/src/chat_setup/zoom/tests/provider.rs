use super::*;
use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::IntoResponse,
};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    sync::{Arc, Mutex},
};

const ID: &str = "app_01";
const PRIVATE: &str = "loopback-marker-123";

struct Provider {
    me: Value,
    validation: Value,
    create_status: StatusCode,
    created: Value,
    details: Value,
    export: Value,
    calls: Vec<(Method, String)>,
}

struct Fixture {
    access: Access,
    digest: String,
    root: String,
    mock: Arc<Mutex<Provider>>,
    task: tokio::task::JoinHandle<()>,
}

impl Fixture {
    async fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("zoom-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let access = Access {
            preview: dir.join("review.json"),
            user_access_token_file: dir.join("oauth"),
        };
        let preview = plan().preview().unwrap();
        let request = preview["review"]["request"].clone();
        fs::write(
            &access.preview,
            format!("{}\n", serde_json::to_string_pretty(&preview).unwrap()),
        )
        .unwrap();
        fs::write(&access.user_access_token_file, format!("{PRIVATE}\n")).unwrap();
        fs::set_permissions(
            &access.user_access_token_file,
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let mock = Arc::new(Mutex::new(Provider {
            me: json!({"id":"user-456","account_id":"account_123","status":"active"}),
            validation: json!({"ok":true}),
            create_status: StatusCode::CREATED,
            created: json!({"app_id":ID,"app_name":"Queue Desk","app_type":"general","development_credentials":{"client_secret":PRIVATE}}),
            details: json!({"app_id":ID,"app_name":"Queue Desk","app_status":"UNPUBLISHED"}),
            export: json!({"manifest":request["manifest"]}),
            calls: vec![],
        }));
        let state = mock.clone();
        let router = Router::new().fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
                let state = state.clone();
                let request = request.clone();
                async move {
                    let mut m = state.lock().unwrap();
                    m.calls.push((method.clone(), uri.to_string()));
                    assert_eq!(headers[header::AUTHORIZATION], format!("Bearer {PRIVATE}"));
                    let (status, value) = match (&method, uri.path()) {
                        (&Method::GET, "/users/me") => (StatusCode::OK, m.me.clone()),
                        (&Method::POST, "/marketplace/apps/manifest/validate") => {
                            assert_eq!(
                                serde_json::from_slice::<Value>(&body).unwrap(),
                                json!({"manifest":request["manifest"]})
                            );
                            (StatusCode::OK, m.validation.clone())
                        }
                        (&Method::POST, "/marketplace/apps") => {
                            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), request);
                            (m.create_status, m.created.clone())
                        }
                        (&Method::GET, "/marketplace/apps/app_01") => {
                            (StatusCode::OK, m.details.clone())
                        }
                        (&Method::GET, "/marketplace/apps/app_01/manifest") => {
                            (StatusCode::OK, m.export.clone())
                        }
                        _ => (StatusCode::IM_A_TEAPOT, json!({})),
                    };
                    let mut r = (status, axum::Json(value)).into_response();
                    if status.is_redirection() {
                        r.headers_mut()
                            .insert(header::LOCATION, "/elsewhere".parse().unwrap());
                    }
                    r
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            access,
            digest: preview["sha256"].as_str().unwrap().to_owned(),
            root,
            mock,
            task,
        }
    }
    fn update(&self, change: impl FnOnce(&mut Provider)) {
        change(&mut self.mock.lock().unwrap());
    }
    async fn create(&self) -> Result<Value> {
        online::create(&self.access, &self.digest, &self.root).await
    }
    async fn check(&self) -> Result<Value> {
        online::check(&self.access, ID, &self.root).await
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
        fs::remove_dir_all(self.access.preview.parent().unwrap()).unwrap();
    }
}

#[tokio::test]
async fn concurrent_create_claims_once_and_never_returns_credentials() {
    let site = Fixture::new().await;
    let (a, b) = tokio::join!(site.create(), site.create());
    assert_ne!(a.is_ok(), b.is_ok());
    let result = a.or(b).unwrap();
    assert_eq!(result["app_id"], ID);
    assert_eq!(result["installation"], "not_checked");
    assert!(!result.to_string().contains(PRIVATE));
    site.update(|m| {
        assert_eq!(
            m.calls
                .iter()
                .filter(|(_, path)| path == "/marketplace/apps")
                .count(),
            1
        );
        assert_eq!(
            m.calls.last().unwrap().1,
            "/marketplace/apps/app_01/manifest"
        );
        m.calls.clear();
    });
    assert!(site.create().await.is_err());
    site.update(|m| assert!(m.calls.is_empty()));
    let marker = fs::read_dir(site.access.preview.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "attempt"))
        .unwrap();
    assert_eq!(
        fs::read_to_string(marker).unwrap(),
        format!("{}\n", site.digest)
    );
}

#[tokio::test]
async fn unconfirmed_write_is_fenced_and_recovery_only_reads() {
    let site = Fixture::new().await;
    site.update(|m| m.create_status = StatusCode::TEMPORARY_REDIRECT);
    let err = site.create().await.unwrap_err();
    assert!(err.to_string().contains("unconfirmed"));
    assert!(!format!("{err:#}").contains(PRIVATE));
    site.update(|m| {
        assert_eq!(m.calls.len(), 3);
        assert_eq!(m.calls[2].1, "/marketplace/apps");
        m.calls.clear();
    });
    assert!(site.create().await.is_err());
    assert_eq!(site.check().await.unwrap()["app_id"], ID);
    site.update(|m| {
        assert_eq!(
            m.calls,
            vec![
                (Method::GET, "/users/me".into()),
                (Method::GET, "/marketplace/apps/app_01".into()),
                (Method::GET, "/marketplace/apps/app_01/manifest".into()),
            ]
        )
    });
}

#[tokio::test]
async fn preflight_rejects_another_operator_account_and_failed_provider_validation() {
    let site = Fixture::new().await;
    let me = site.mock.lock().unwrap().me.clone();
    for key in ["id", "account_id", "status"] {
        site.update(|m| {
            m.me = me.clone();
            m.me[key] = json!("different");
        });
        assert!(site.create().await.is_err());
    }
    site.update(|m| {
        assert_eq!(m.calls.len(), 3);
        m.me = me;
        m.validation = json!({"ok":false,"errors":[{"message":PRIVATE}]});
    });
    let error = site.create().await.unwrap_err();
    assert!(!format!("{error:#}").contains(PRIVATE));
    site.update(|m| {
        assert!(m.calls.iter().all(|(_, p)| p != "/marketplace/apps"));
        m.validation = json!({"ok":true});
    });
    assert!(site.create().await.is_ok());
}

#[tokio::test]
async fn changed_preview_bad_digest_or_open_token_fails_before_network() {
    let site = Fixture::new().await;
    assert!(
        online::create(&site.access, "another", &site.root)
            .await
            .is_err()
    );
    fs::set_permissions(
        &site.access.user_access_token_file,
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert!(site.create().await.is_err());
    fs::set_permissions(
        &site.access.user_access_token_file,
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let mut preview = plan().preview().unwrap();
    preview["review"]["request"]["manifest"]["oauth_information"]["scopes"] =
        json!([{"scope":"user:read:user"}]);
    fs::write(
        &site.access.preview,
        serde_json::to_vec_pretty(&preview).unwrap(),
    )
    .unwrap();
    assert!(site.create().await.is_err());
    for malformed in ["[]", r#"{"review":42}"#, r#"{"review":"private"}"#] {
        fs::write(&site.access.preview, malformed).unwrap();
        assert!(site.create().await.is_err());
    }
    site.update(|m| assert!(m.calls.is_empty()));
}

#[tokio::test]
async fn details_and_export_both_need_to_match_after_a_201() {
    let site = Fixture::new().await;
    site.update(|m| m.details["app_status"] = json!("PUBLISHED"));
    assert!(
        site.create()
            .await
            .unwrap_err()
            .to_string()
            .contains("unconfirmed")
    );
    site.update(|m| {
        m.calls.clear();
        m.details["app_status"] = json!("UNPUBLISHED");
        m.details["app_id"] = json!("other");
    });
    assert!(site.check().await.is_err());
    site.update(|m| {
        m.details["app_id"] = json!(ID);
        let chat = &mut m.export["manifest"]["features"]["team_chat_subscription"];
        chat["slash_command"]["development_message_url"] = json!("https://another.example.org/bot");
    });
    assert!(site.check().await.is_err());
    site.update(|m| {
        m.export["manifest"] = plan().app.manifest().unwrap();
        m.export["manifest"]["oauth_information"]["scopes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"scope":"user:read:user"}));
    });
    assert!(site.check().await.is_err());
    site.update(|m| assert!(m.calls.iter().all(|(method, _)| *method == Method::GET)));
}

#[tokio::test]
async fn missing_acknowledgement_after_a_write_cannot_be_replayed() {
    let site = Fixture::new().await;
    site.update(|m| m.created = json!({"development_credentials":{"client_secret":PRIVATE}}));
    let error = site.create().await.unwrap_err();
    assert!(!format!("{error:#}").contains(PRIVATE));
    assert!(site.create().await.is_err());
    assert_eq!(site.check().await.unwrap()["app_id"], ID);
    site.update(|m| {
        assert_eq!(
            m.calls
                .iter()
                .filter(|(_, p)| p == "/marketplace/apps")
                .count(),
            1
        )
    });
}

#[tokio::test]
async fn bad_create_id_cannot_choose_a_different_request_target() {
    for id in ["../users", PRIVATE] {
        let site = Fixture::new().await;
        site.update(|m| m.created["app_id"] = json!(id));
        let error = site.create().await.unwrap_err();
        assert!(error.to_string().contains("unconfirmed"));
        assert!(!format!("{error:#}").contains(PRIVATE));
        site.update(|m| assert_eq!(m.calls.len(), 3));
    }
}
