use super::*;
use crate::chat_setup::cliq::online::{self, Mode};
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

const TOKEN: &str = "synthetic-cliq-token";
const BOT_ID: &str = "53719000002124012";
const PERSON: &str = "creator@example.org";

fn detail() -> Value {
    json!({
        "unique_name":"queuehelper","id":BOT_ID,"name":"Queue Helper","description":"Private setup",
        "creator":{"id":"1234567","name":"Example"},"status":"enabled","type":"custom",
        "execution_type":"deluge","default":false,"calls":"disabled","scope":"personal",
        "channel_participation":[],"handlers":[],"subscriber_count":1,
    })
}

struct State {
    account: Value,
    user: Value,
    status: StatusCode,
    bots: Vec<Value>,
    continuation: Option<Value>,
    record: Value,
    members: Value,
    log: Vec<(Method, String)>,
}

struct Site {
    root: String,
    access: Access,
    digest: String,
    api: Arc<Mutex<State>>,
    server: tokio::task::JoinHandle<()>,
}

impl Site {
    async fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cliq-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let access = Access {
            preview: path.join("review"),
            user_access_token_file: path.join("operator"),
        };
        let data = example().review().unwrap();
        let digest = data["sha256"].as_str().unwrap().to_owned();
        fs::write(
            &access.preview,
            format!("{}\n", serde_json::to_string_pretty(&data).unwrap()),
        )
        .unwrap();
        fs::write(&access.user_access_token_file, format!("{TOKEN}\n")).unwrap();
        fs::set_permissions(
            &access.user_access_token_file,
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let api = Arc::new(Mutex::new(State {
            account: json!({"sub":"537.782","email":PERSON,"email_verified":true}),
            user: json!({"id":"1234567","organization_id":"671001","status":"active","email_id":PERSON,"zoid":"9999"}),
            status: StatusCode::OK,
            bots: vec![],
            continuation: None,
            record: detail(),
            members: json!({"url":"/api/v3/bots/b-53719000002124012/subscribers","type":"bot_subscriber","data":[{"user_id":"1234567","email_id":PERSON}]}),
            log: vec![],
        }));
        let state = api.clone();
        let app=Router::new().fallback(move|method:Method,uri:Uri,headers:HeaderMap,body:Bytes|{
            let state=state.clone();
            async move{
                let mut s=state.lock().unwrap();
                s.log.push((method.clone(),uri.to_string()));
                assert_eq!(headers[header::AUTHORIZATION],format!("Bearer {TOKEN}"));
                let (code,reply)=match (&method,uri.to_string().as_str()){
                    (&Method::GET,"/oauth/v2/userinfo")=>(StatusCode::OK,s.account.clone()),
                    (&Method::GET,"/api/v2/users/1234567")=>(StatusCode::OK,json!({"data":s.user})),
                    (&Method::GET,"/api/v3/bots?limit=50")=>{
                        let mut page=json!({"type":"bot","url":"/api/v3/bots","data":s.bots});
                        if s.continuation.is_some(){page["next_token"]=json!("a+/=");}
                        (StatusCode::OK,page)
                    }
                    (&Method::GET,"/api/v3/bots?limit=50&next_token=a%2B%2F%3D")=>(StatusCode::OK,s.continuation.clone().unwrap()),
                    (&Method::GET,"/api/v3/bots/b-53719000002124012")=>(StatusCode::OK,json!({"type":"bot","url":"/api/v3/bots/b-53719000002124012","data":s.record})),
                    (&Method::GET,"/api/v3/bots/b-53719000002124012/subscribers?limit=2")=>(StatusCode::OK,s.members.clone()),
                    (&Method::POST,"/api/v3/bots")=>{
                        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(),data_request());
                        s.bots.push(detail());
                        (s.status,json!({"type":"bot","url":"/api/v3/bots","data":detail()}))
                    }
                    _=>(StatusCode::IM_A_TEAPOT,json!({})),
                };
                let mut response=(code,axum::Json(if code.is_success(){reply}else{json!({"message":TOKEN})})).into_response();
                if code.is_redirection(){response.headers_mut().insert(header::LOCATION,"/foreign".parse().unwrap());}
                response
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            root,
            access,
            digest,
            api,
            server,
        }
    }

    fn edit(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.api.lock().unwrap());
    }
    async fn create(&self) -> Result<Value> {
        online::execute(&self.access, Mode::Create(&self.digest), Some(&self.root)).await
    }
    async fn check(&self) -> Result<Value> {
        online::execute(&self.access, Mode::Check(BOT_ID), Some(&self.root)).await
    }
}
fn data_request() -> Value {
    json!({"name":"Queue Helper","description":"Private setup","calls":"disabled","channel_participation":[],"scope":"personal","execution_type":"deluge"})
}
impl Drop for Site {
    fn drop(&mut self) {
        self.server.abort();
        fs::remove_dir_all(self.access.preview.parent().unwrap()).unwrap();
    }
}

#[tokio::test]
async fn exact_creator_and_directory_membership_are_required_for_registration() {
    let site = Site::new().await;
    let me = online::identify(
        Region::Us,
        "1234567",
        &site.access.user_access_token_file,
        Some(&site.root),
    )
    .await
    .unwrap();
    assert_eq!(
        me,
        json!({"region":"us","operator_id":"1234567","organization_id":"671001","operator_subject":"537.782"})
    );
    let (account, user) = {
        let s = site.api.lock().unwrap();
        (s.account.clone(), s.user.clone())
    };
    for (identity, key, value) in [
        (true, "sub", json!("another-subject")),
        (true, "email_verified", json!(false)),
        (false, "email_id", json!("another@example.org")),
        (false, "id", json!("987")),
        (false, "organization_id", json!("9999")),
        (false, "status", json!("inactive")),
        (false, "organization_id", Value::Null),
    ] {
        site.edit(|s| {
            s.account = account.clone();
            s.user = user.clone();
            if identity {
                s.account[key] = value;
            } else {
                s.user[key] = value;
            }
        });
        assert!(site.create().await.is_err(), "{key}");
    }
    site.edit(|s| {
        assert!(
            s.log
                .iter()
                .all(|(m, p)| *m == Method::GET && !p.contains("/bots"))
        )
    });
}

#[tokio::test]
async fn concurrency_cannot_create_twice_and_permanent_identity_must_survive_rename() {
    let site = Site::new().await;
    let (first, other) = tokio::join!(site.create(), site.create());
    assert_ne!(first.is_ok(), other.is_ok());
    let saved = first.or(other).unwrap();
    assert_eq!(saved["bot_id"], BOT_ID);
    assert_eq!(saved["unique_name"], "queuehelper");
    assert!(!saved.to_string().contains(PERSON));
    assert!(!saved.to_string().contains(TOKEN));
    site.edit(|s| {
        assert_eq!(s.log.iter().filter(|(m, _)| *m == Method::POST).count(), 1);
        assert!(s.log.last().unwrap().1.ends_with("/subscribers?limit=2"));
        s.log.clear();
        s.bots[0]["unique_name"] = json!("replacement");
        s.record["unique_name"] = json!("replacement");
    });
    assert!(site.check().await.is_err());
    assert!(site.create().await.is_err());
    site.edit(|s| assert!(s.log.iter().all(|(m, _)| *m == Method::GET)));
}

#[tokio::test]
async fn lost_ack_leaves_a_fence_even_before_the_bot_becomes_visible() {
    let site = Site::new().await;
    site.edit(|s| s.status = StatusCode::TEMPORARY_REDIRECT);
    let err = site.create().await.unwrap_err();
    assert!(err.to_string().contains("unconfirmed"));
    assert!(!format!("{err:#}").contains(TOKEN));
    site.edit(|s| {
        assert!(!s.log.iter().any(|(_, p)| p == "/foreign"));
        s.bots.clear();
        s.log.clear();
    });
    assert!(site.create().await.is_err());
    assert!(site.check().await.is_err());
    site.edit(|s| s.bots.push(detail()));
    assert_eq!(site.check().await.unwrap()["bot_id"], BOT_ID);
    site.edit(|s| assert!(s.log.iter().all(|(m, _)| *m == Method::GET)));
}

#[tokio::test]
async fn calls_channel_rights_group_visibility_and_unexpected_handlers_fail_closed() {
    let site = Site::new().await;
    site.edit(|s| s.record["calls"] = json!("enabled"));
    let error = site.create().await.unwrap_err();
    assert!(error.to_string().contains("unconfirmed"));
    for (key, value) in [
        ("scope", json!("organization")),
        ("team_ids", json!(["100"])),
        ("channel_participation", json!(["listen_message"])),
        ("execution_type", json!("webhook")),
        ("handlers", json!([{"type":"message_handler"}])),
        ("creator", json!({"id":"7654321"})),
        ("subscriber_count", json!(2)),
        ("name", json!("Another")),
    ] {
        site.edit(|s| {
            s.record = detail();
            s.record[key] = value;
        });
        assert!(site.check().await.is_err(), "{key}");
    }
    site.edit(|s| {
        s.record = detail();
        s.members["data"][0]["user_id"] = json!("7654321");
    });
    assert!(site.check().await.is_err());
    site.edit(|s| {
        s.members["data"][0]["user_id"] = json!("1234567");
        s.members["next_token"] = json!("more");
    });
    assert!(site.check().await.is_err());
    site.edit(|s| {
        s.members.as_object_mut().unwrap().remove("next_token");
        s.members["url"] = json!("/api/v3/bots/b-111/subscribers");
    });
    assert!(site.check().await.is_err());
    site.edit(|s| s.members["url"] = json!("/api/v3/bots/queuehelper/subscribers"));
    assert_eq!(site.check().await.unwrap()["status"], "private_bot_matches");
}

#[tokio::test]
async fn complete_listing_required_before_create() {
    let site = Site::new().await;
    for more in [
        json!({"url":"/api/v3/bots","type":"bot","data":[detail()]}),
        json!({"url":"/api/v3/bots","type":"bot","data":[],"next_token":"a+/="}),
        json!({"url":"/api/v3/bots","type":"bot","data":[],"has_more":true}),
        json!({"url":"/api/v3/bots","type":"bot","data":[detail(),detail()]}),
    ] {
        site.edit(|s| s.continuation = Some(more));
        assert!(site.create().await.is_err());
    }
    site.edit(|s| {
        assert!(s.log.iter().all(|(m, _)| *m == Method::GET));
        assert_eq!(
            s.log
                .iter()
                .filter(|(_, p)| p.ends_with("next_token=a%2B%2F%3D"))
                .count(),
            4
        );
        s.continuation = Some(json!({"type":"bot","url":"/api/v3/bots","data":[]}));
    });
    assert!(site.create().await.is_ok());
}

#[tokio::test]
async fn stale_consent_and_world_readable_credentials_fail_offline() {
    let site = Site::new().await;
    assert!(
        online::execute(&site.access, Mode::Create("incorrect"), Some(&site.root))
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
    let mut preview = example().review().unwrap();
    preview["review"]["request"]["scope"] = json!("team");
    fs::write(
        &site.access.preview,
        serde_json::to_vec_pretty(&preview).unwrap(),
    )
    .unwrap();
    assert!(site.create().await.is_err());
    site.edit(|s| assert!(s.log.is_empty()));
}
