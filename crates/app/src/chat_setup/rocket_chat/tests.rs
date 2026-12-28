use super::*;
use axum::{
    Json, Router,
    extract::Request,
    response::{IntoResponse, Response},
};
use std::{
    io::Write,
    net::SocketAddr,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    sync::{Arc, Mutex},
};
use tokio::{net::TcpListener, task::JoinHandle};
use uuid::Uuid;

const OPERATOR: &str = "OperatorUser12345";
const BOT: &str = "InactiveBot123456";
const TOKEN: &str = "synthetic-operator-only";

fn plan() -> VerifyBot {
    VerifyBot {
        approved_server: "https://chat.example.org".into(),
        operator_id: OPERATOR.into(),
        bot_id: BOT.into(),
        username: "desk.bot".into(),
        token_file: None,
        confirm: None,
    }
}

fn accounts() -> [Value; 4] {
    let me = json!({"success":true, "_id":OPERATOR, "username":"pat", "active":true,
        "roles":["admin","user"], "emails":[{"address":"private@example.org"}]});
    let human = json!({"success":true, "user":{"_id":OPERATOR,"username":"pat","type":"user",
        "roles":["user","admin"],"active":true}});
    let bot = json!({"success":true,"user":{"_id":BOT,"username":"desk.bot","name":"Private profile",
        "roles":["bot"],"type":"user","active":false,"rooms":[]}});
    [me, human, bot.clone(), bot]
}

struct Site {
    address: SocketAddr,
    task: JoinHandle<()>,
    requests: Arc<Mutex<Vec<String>>>,
    args: VerifyBot,
}

impl Site {
    async fn new(replies: Vec<Response>) -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let replies = Arc::new(Mutex::new(replies.into_iter()));
        let router = Router::new().fallback(move |req: Request| {
            let replies = replies.clone();
            let log = log.clone();
            async move {
                log.lock().unwrap().push(req.uri().to_string());
                assert_eq!(req.method(), "GET");
                assert_eq!(req.headers()["x-user-id"], OPERATOR);
                assert_eq!(req.headers()["x-auth-token"], TOKEN);
                replies
                    .lock()
                    .unwrap()
                    .next()
                    .unwrap_or_else(|| StatusCode::GONE.into_response())
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let path = std::env::temp_dir().join(format!("rocket-chat-{}", Uuid::new_v4()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        writeln!(file, "{TOKEN}").unwrap();
        let mut args = plan();
        args.token_file = Some(path);
        args.confirm = Some(args.review().unwrap().1);
        Self {
            address,
            task,
            requests,
            args,
        }
    }

    async fn json(rows: [Value; 4]) -> Self {
        Self::new(rows.into_iter().map(|v| Json(v).into_response()).collect()).await
    }

    async fn verify(&self) -> Result<Value> {
        inspect(&self.args, Some(self.address)).await
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        self.task.abort();
        fs::remove_file(self.args.token_file.as_ref().unwrap()).unwrap();
    }
}

#[tokio::test]
async fn review_locally_then_match_both_lookups_with_only_gets() {
    let site = Site::json(accounts()).await;
    let preview = inspect(&plan(), Some(site.address)).await.unwrap();
    assert_eq!(preview["status"], "review_required");
    assert!(site.requests.lock().unwrap().is_empty());
    let result = site.verify().await.unwrap();
    assert_eq!(result["review_sha256"], preview["review_sha256"]);
    assert_eq!(result["status"], "verified_inactive_bot");
    assert_eq!(result["plan"], preview["plan"]);
    assert_eq!(
        *site.requests.lock().unwrap(),
        [
            "/api/v1/me",
            "/api/v1/users.info?userId=OperatorUser12345",
            "/api/v1/users.info?userId=InactiveBot123456&includeUserRooms=true",
            "/api/v1/users.info?username=desk.bot&includeUserRooms=true"
        ]
    );
    for private in [TOKEN, "private@example.org", "Private profile"] {
        assert!(!result.to_string().contains(private));
    }
}

#[tokio::test]
async fn changed_plan_or_invalid_destination_stops_before_authentication() {
    let mut site = Site::json(accounts()).await;
    for origin in [
        "http://chat.example.org",
        "https://chat.example.org/",
        "https://chat.example.org/path",
        "https://admin@chat.example.org",
        "https://chat.example.org?tenant=one",
        "https://chat.example.org#other",
        "https://chat.example.org.",
        "https://chat.localhost",
        "https://127.0.0.1",
        "https://chat.example.org:0",
        "https://other.example.org",
    ] {
        site.args.approved_server = origin.to_owned();
        assert!(site.verify().await.is_err());
    }
    site.args.approved_server = plan().approved_server;
    for name in [
        "bad&includeUserRooms=false",
        "moved-user",
        "../",
        "other/room",
        "",
    ] {
        site.args.username = name.into();
        assert!(site.verify().await.is_err());
    }
    site.args.username = plan().username;
    site.args.operator_id = BOT.into();
    assert!(site.verify().await.is_err());
    site.args.operator_id = OPERATOR.into();
    site.args.bot_id = "Different12345678".into();
    assert!(site.verify().await.is_err());
    assert!(site.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn require_the_current_local_human_administrator_before_reading_the_target() {
    for (index, field, value) in [
        (0, "_id", json!("another-user")),
        (0, "active", json!(false)),
        (0, "roles", json!(["user"])),
        (0, "roles", json!(["admin", "bot"])),
        (0, "type", json!("app")),
        (0, "success", json!(false)),
        (1, "type", json!("bot")),
        (1, "type", Value::Null),
        (1, "username", json!("different")),
        (1, "active", json!(false)),
        (1, "federated", json!(true)),
        (1, "roles", json!(["guest", "admin"])),
    ] {
        let mut rows = accounts();
        if index == 0 {
            rows[0][field] = value;
        } else {
            rows[1]["user"][field] = value;
        }
        let site = Site::json(rows).await;
        assert!(site.verify().await.is_err(), "{index} {field}");
        assert_eq!(site.requests.lock().unwrap().len(), index + 1);
    }
}

#[tokio::test]
async fn reject_unverified_membership_extra_roles_or_replacement_on_either_lookup() {
    for index in [2, 3] {
        for (field, value) in [
            ("active", json!(true)),
            ("federated", json!(true)),
            ("type", json!("app")),
            ("_id", json!("replacement")),
            ("username", json!("other.bot")),
            ("roles", json!(["bot", "user"])),
            ("roles", json!(["admin"])),
            ("rooms", json!([{"name":"private-room"}])),
            ("rooms", Value::Null),
        ] {
            let mut data = accounts();
            data[index]["user"][field] = value;
            let site = Site::json(data).await;
            let error = site.verify().await.unwrap_err().to_string();
            assert!(!error.contains("private-room"));
            assert_eq!(site.requests.lock().unwrap().len(), index + 1);
        }
    }
    let mut data = accounts();
    data[3]["user"].as_object_mut().unwrap().remove("rooms");
    assert!(Site::json(data).await.verify().await.is_err());
    let mut data = accounts();
    data[3]["user"]["type"] = json!("bot");
    assert!(Site::json(data).await.verify().await.is_err());
}

#[tokio::test]
async fn invalid_token_files_never_send_a_request() {
    let site = Site::json(accounts()).await;
    let file = site.args.token_file.as_ref().unwrap();
    let link = file.with_extension("link");
    std::os::unix::fs::symlink(file, &link).unwrap();
    assert!(token(&link).is_err());
    fs::remove_file(link).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(site.verify().await.is_err());
    fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
    for value in ["".to_owned(), "one\ntwo".into(), "X".repeat(4097)] {
        fs::write(file, value).unwrap();
        assert!(site.verify().await.is_err());
    }
    assert!(site.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn untrusted_responses_are_bounded_not_echoed_or_followed() {
    for response in [
        (StatusCode::TEMPORARY_REDIRECT, [("location", "/other")]).into_response(),
        (StatusCode::TOO_MANY_REQUESTS, TOKEN).into_response(),
        Json(json!({"success":false, "error":TOKEN})).into_response(),
        Json(json!({"value":"x".repeat(131072)})).into_response(),
        TOKEN.into_response(),
    ] {
        let site = Site::new(vec![response]).await;
        let error = site.verify().await.unwrap_err().to_string();
        assert!(!error.contains(TOKEN));
        assert_eq!(*site.requests.lock().unwrap(), ["/api/v1/me"]);
    }
}
