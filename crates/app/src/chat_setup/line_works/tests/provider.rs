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

const TOKEN: &str = "local-fixture-only";
const ID: i64 = 2000001;
const DOMAIN: &str = "/bots/2000001/domains/12345678";

struct Provider {
    identity: Value,
    bots: Vec<Value>,
    second: Option<Value>,
    detail: Value,
    domains: Vec<Value>,
    members: Vec<String>,
    register: StatusCode,
    enable: StatusCode,
    calls: Vec<(Method, String)>,
}

struct Fixture {
    tenant: Access,
    tenant_digest: String,
    domain: Access,
    domain_digest: String,
    root: String,
    state: Arc<Mutex<Provider>>,
    handle: tokio::task::JoinHandle<()>,
}

impl Fixture {
    async fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("line-works-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let token = dir.join("operator");
        fs::write(&token, format!("{TOKEN}\n")).unwrap();
        fs::set_permissions(&token, fs::Permissions::from_mode(0o600)).unwrap();
        let mut target = sample();
        let save = |name: &str, target: &Target| {
            let data = target.review().unwrap();
            let preview = dir.join(name);
            fs::write(
                &preview,
                format!("{}\n", serde_json::to_string_pretty(&data).unwrap()),
            )
            .unwrap();
            (
                Access {
                    preview,
                    user_access_token_file: token.clone(),
                },
                data["sha256"].as_str().unwrap().to_owned(),
            )
        };
        let (tenant, tenant_digest) = save("tenant", &target);
        target.bot_id = Some(ID);
        let (domain, domain_digest) = save("domain", &target);
        let expected = target.plan.bot().unwrap();
        let mut detail = expected.clone();
        detail["botId"] = json!(ID);
        detail["subadministrators"] = json!([]);
        detail["createdTime"] = json!("2026-01-01T00:00:00Z");
        let state = Arc::new(Mutex::new(Provider {
            identity: json!({"domainId":12345678,"userId":"admin-42","isAdministrator":true,
                "isPending":false,"isSuspended":false,"isAwaiting":false,"isDeleted":false}),
            bots: vec![],
            second: None,
            detail,
            domains: vec![],
            members: vec![],
            register: StatusCode::CREATED,
            enable: StatusCode::CREATED,
            calls: vec![],
        }));
        let shared = state.clone();
        let app=Router::new().fallback(move|method:Method,uri:Uri,headers:HeaderMap,body:Bytes|{
            let shared=shared.clone();
            let expected=expected.clone();
            async move{
                let mut s=shared.lock().unwrap();
                s.calls.push((method.clone(),uri.to_string()));
                assert_eq!(headers[header::AUTHORIZATION],format!("Bearer {TOKEN}"));
                let (status,data)=match (&method,uri.path()) {
                    (&Method::GET,"/users/me")=>(StatusCode::OK,s.identity.clone()),
                    (&Method::GET,"/bots") if uri.query()==Some("count=100")=>{
                        let mut data=json!({"bots":s.bots});
                        if s.second.is_some(){data["responseMetaData"]=json!({"nextCursor":"a+/="});}
                        (StatusCode::OK,data)
                    }
                    (&Method::GET,"/bots") if uri.query()==Some("count=100&cursor=a%2B%2F%3D")=>(StatusCode::OK,s.second.clone().unwrap()),
                    (&Method::GET,"/bots/2000001")=>(StatusCode::OK,s.detail.clone()),
                    (&Method::GET,"/bots/2000001/domains")=>(StatusCode::OK,json!({"domains":s.domains})),
                    (&Method::GET,"/bots/2000001/domains/12345678/members")=>(StatusCode::OK,json!({"members":s.members})),
                    (&Method::POST,"/bots")=>{
                        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(),expected);
                        s.bots.push(json!({"botId":ID,"botName":"Queue Desk","photoUrl":"https://desk.example.org/bot.png"}));
                        (s.register,s.detail.clone())
                    }
                    (&Method::POST,DOMAIN)=>{
                        let mut settings=serde_json::from_slice::<Value>(&body).unwrap();
                        assert_eq!(settings,json!({"visible":false,"allowToSelectedMember":true}));
                        settings["domainId"]=json!(12345678);
                        s.domains.push(settings.clone());
                        (s.enable,settings)
                    }
                    _=>(StatusCode::IM_A_TEAPOT,json!({})),
                };
                let mut r=(status,axum::Json(if status.is_success(){data}else{json!({"error":TOKEN})})).into_response();
                if status.is_redirection(){r.headers_mut().insert(header::LOCATION,"/unexpected".parse().unwrap());}
                r
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            tenant,
            tenant_digest,
            domain,
            domain_digest,
            root,
            state,
            handle,
        }
    }
    fn update(&self, f: impl FnOnce(&mut Provider)) {
        f(&mut self.state.lock().unwrap());
    }
    async fn register(&self) -> Result<Value> {
        online::execute(
            &self.tenant,
            Mode::Register(&self.tenant_digest),
            &self.root,
        )
        .await
    }
    async fn enable(&self) -> Result<Value> {
        online::execute(&self.domain, Mode::Enable(&self.domain_digest), &self.root).await
    }
    async fn check(&self, access: &Access) -> Result<Value> {
        online::execute(access, Mode::Check, &self.root).await
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.handle.abort();
        fs::remove_dir_all(self.tenant.preview.parent().unwrap()).unwrap();
    }
}

#[tokio::test]
async fn only_two_distinct_confirmations_can_register_then_enable() {
    let fixture = Fixture::new().await;
    assert!(fixture.enable().await.is_err());
    assert!(
        online::execute(
            &fixture.tenant,
            Mode::Enable(&fixture.tenant_digest),
            &fixture.root
        )
        .await
        .is_err()
    );
    fixture.update(|s| assert!(s.calls.is_empty()));
    let (a, b) = tokio::join!(fixture.register(), fixture.register());
    assert_ne!(a.is_ok(), b.is_ok());
    let saved = a.or(b).unwrap();
    assert_eq!(saved["status"], "tenant_only");
    assert_eq!(saved["bot_id"], ID);
    assert!(!saved.to_string().contains(TOKEN));
    assert!(
        online::execute(
            &fixture.domain,
            Mode::Enable(&fixture.tenant_digest),
            &fixture.root
        )
        .await
        .is_err()
    );
    fixture.update(|s| assert!(s.domains.is_empty()));
    assert_eq!(
        fixture.enable().await.unwrap()["status"],
        "hidden_selected_only_no_members"
    );
    assert!(fixture.enable().await.is_err());
    fixture.update(|s| {
        let posted = s
            .calls
            .iter()
            .filter(|(m, _)| *m == Method::POST)
            .map(|(_, p)| p.as_str())
            .collect::<Vec<_>>();
        assert_eq!(posted, vec!["/bots", DOMAIN]);
        assert!(
            s.calls
                .iter()
                .any(|(_, p)| p == "/bots/2000001/domains/12345678/members?count=100")
        );
    });
}

#[tokio::test]
async fn ambiguous_creations_are_fenced_and_reconciled_by_reads_only() {
    let fixture = Fixture::new().await;
    fixture.update(|s| s.register = StatusCode::TEMPORARY_REDIRECT);
    let err = fixture.register().await.unwrap_err();
    assert!(err.to_string().contains("unconfirmed"));
    assert!(!format!("{err:#}").contains(TOKEN));
    fixture.update(|s| {
        assert!(!s.calls.iter().any(|(_, path)| path == "/unexpected"));
        s.bots.clear();
        s.calls.clear();
    });
    assert!(fixture.register().await.is_err());
    fixture.update(|s| s.bots.push(json!({"botId":ID,"botName":"Queue Desk"})));
    assert_eq!(fixture.check(&fixture.tenant).await.unwrap()["bot_id"], ID);
    fixture.update(|s| {
        assert!(s.calls.iter().all(|(m, _)| *m == Method::GET));
        s.enable = StatusCode::BAD_GATEWAY;
    });
    assert!(
        fixture
            .enable()
            .await
            .unwrap_err()
            .to_string()
            .contains("unconfirmed")
    );
    fixture.update(|s| s.calls.clear());
    assert_eq!(
        fixture.check(&fixture.domain).await.unwrap()["status"],
        "hidden_selected_only_no_members"
    );
    fixture.update(|s| {
        s.domains.clear();
        s.calls.clear();
    });
    assert!(fixture.enable().await.is_err());
    assert!(fixture.check(&fixture.domain).await.is_err());
    fixture.update(|s| assert!(s.calls.iter().all(|(m, _)| *m == Method::GET)));
}

#[tokio::test]
async fn wrong_operator_domain_or_inactive_accounts_cannot_act() {
    let fixture = Fixture::new().await;
    let me = fixture.state.lock().unwrap().identity.clone();
    for (key, invalid) in [
        ("domainId", json!(8675309)),
        ("userId", json!("another-admin")),
        ("isAdministrator", json!(false)),
        ("isPending", json!(true)),
        ("isSuspended", json!(true)),
        ("isAwaiting", json!(true)),
        ("isDeleted", json!(true)),
        ("isDeleted", Value::Null),
    ] {
        fixture.update(|s| {
            s.identity = me.clone();
            s.identity[key] = invalid;
        });
        assert!(fixture.register().await.is_err(), "{key}");
    }
    fixture.update(|s| {
        assert!(
            s.calls
                .iter()
                .all(|(m, p)| *m == Method::GET && p == "/users/me")
        )
    });
}

#[tokio::test]
async fn conflicting_names_and_incomplete_pagination_stop_preflight() {
    let fixture = Fixture::new().await;
    for next in [
        json!({"bots":[{"botId":ID,"botName":"Queue Desk"}]}),
        json!({"bots":[{"botId":ID,"botName":"Another","i18nBotNames":[{"botName":"QUEUE DESK"}]}]}),
        json!({"bots":[],"responseMetaData":{"nextCursor":"a+/="}}),
        json!({"bots":[],"continuation":true}),
        json!({"bots":[{"botId":0,"botName":"Another"}]}),
        json!({"bots":[{"botId":ID,"botName":"Queue Desk"},{"botId":ID+1,"botName":"Queue Desk"}]}),
    ] {
        fixture.update(|s| s.second = Some(next));
        assert!(fixture.register().await.is_err());
    }
    fixture.update(|s| {
        assert_eq!(
            s.calls
                .iter()
                .filter(|(_, p)| p.ends_with("cursor=a%2B%2F%3D"))
                .count(),
            6
        );
        assert!(s.calls.iter().all(|(m, _)| *m == Method::GET));
        s.second = Some(json!({"bots":[]}));
    });
    assert!(fixture.register().await.is_ok());
}

#[tokio::test]
async fn pinned_bot_and_exact_access_must_survive_each_read_back() {
    let fixture = Fixture::new().await;
    fixture.register().await.unwrap();
    let original = fixture.state.lock().unwrap().detail.clone();
    fixture.update(|s| {
        s.calls.clear();
        s.bots[0]["botId"] = json!(ID + 1);
    });
    assert!(fixture.enable().await.is_err());
    fixture.update(|s| s.bots[0]["botId"] = json!(ID));
    for (key, invalid) in [
        ("allowDomains", json!([12345678, 12345679])),
        ("administrators", json!(["other"])),
        ("callbackUrl", json!("https://elsewhere.example.org/events")),
        ("enableGroupJoin", json!(true)),
        ("botId", json!(ID + 1)),
        ("channelEvents", json!(["message", "postback"])),
    ] {
        fixture.update(|s| {
            s.detail = original.clone();
            s.detail[key] = invalid;
        });
        assert!(fixture.enable().await.is_err());
    }
    fixture.update(|s| {
        assert!(s.calls.iter().all(|(m, _)| *m == Method::GET));
        s.detail = original;
        s.members.push("All users".into());
    });
    assert!(
        fixture
            .enable()
            .await
            .unwrap_err()
            .to_string()
            .contains("unconfirmed")
    );
    fixture.update(|s| {
        s.members.clear();
        s.domains[0]["visible"] = json!(true);
    });
    assert!(fixture.check(&fixture.domain).await.is_err());
    fixture.update(|s| {
        s.domains[0]["visible"] = json!(false);
        s.domains[0]["allowToSelectedMember"] = json!(false);
    });
    assert!(fixture.check(&fixture.domain).await.is_err());
}

#[tokio::test]
async fn untrusted_preview_and_unprotected_tokens_are_rejected_offline() {
    let fixture = Fixture::new().await;
    fs::set_permissions(
        &fixture.tenant.user_access_token_file,
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert!(fixture.register().await.is_err());
    fs::set_permissions(
        &fixture.tenant.user_access_token_file,
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let mut altered = sample().review().unwrap();
    altered["review"]["request"]["enableGroupJoin"] = json!(true);
    fs::write(
        &fixture.tenant.preview,
        serde_json::to_vec_pretty(&altered).unwrap(),
    )
    .unwrap();
    assert!(fixture.register().await.is_err());
    fixture.update(|s| assert!(s.calls.is_empty()));
}
