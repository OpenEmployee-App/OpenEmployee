use super::*;
use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    sync::{Arc, Mutex},
    time::Duration,
};

const OWNER: &str = "a1234567890123456789012345";
const USER: &str = "b1234567890123456789012345";
const OTHER: &str = "c1234567890123456789012345";
const TOKEN: &str = "fixture-operator-only";

#[derive(Clone, Copy)]
enum Reply {
    Created,
    Lost,
    ErrorAfterSave,
    Rejected,
    WrongOwner,
}

struct State {
    human: Value,
    user: Value,
    bot: Value,
    visible: bool,
    lookup: Option<StatusCode>,
    reply: Reply,
    posts: usize,
    reads: usize,
    unexpected: bool,
    directory: PathBuf,
}

impl State {
    fn handle(
        &mut self,
        method: Method,
        uri: Uri,
        headers: HeaderMap,
        bytes: Bytes,
    ) -> (Response, bool) {
        assert_eq!(
            headers.get(header::AUTHORIZATION).unwrap(),
            format!("Bearer {TOKEN}").as_str()
        );
        let target = uri.path_and_query().unwrap().as_str();
        let mut delay = false;
        let response = if method == Method::POST {
            self.posts += 1;
            assert_eq!(target, "/api/v4/bots");
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"username":"oe-support","display_name":"Support","description":"Triage"})
            );
            // The POST must not reach the server before an exclusive and
            // readable claim exists, even if we later lose the response.
            let path = fs::read_dir(&self.directory)
                .unwrap()
                .flatten()
                .find(|f| f.file_name().to_string_lossy().ends_with(".attempt.json"))
                .unwrap()
                .path();
            let marker: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert_eq!(marker["plan"]["owner_id"], OWNER);
            self.visible = !matches!(self.reply, Reply::Rejected);
            match self.reply {
                Reply::Created => (StatusCode::CREATED, Json(self.bot.clone())).into_response(),
                Reply::Lost => {
                    delay = true;
                    (StatusCode::CREATED, Json(self.bot.clone())).into_response()
                }
                Reply::ErrorAfterSave | Reply::Rejected => {
                    (StatusCode::INTERNAL_SERVER_ERROR, TOKEN).into_response()
                }
                Reply::WrongOwner => {
                    let mut response = self.bot.clone();
                    response["owner_id"] = json!(OTHER);
                    (StatusCode::CREATED, Json(response)).into_response()
                }
            }
        } else {
            self.reads += 1;
            assert_eq!(method, Method::GET);
            match target {
                "/api/v4/users/me" => Json(self.human.clone()).into_response(),
                "/api/v4/users/username/oe-support" => {
                    if let Some(code) = self.lookup {
                        (
                            code,
                            [(header::LOCATION, "/unexpected")],
                            Json(json!({"id":"proxy","message":TOKEN,"status_code":404})),
                        )
                            .into_response()
                    } else if self.visible {
                        Json(self.user.clone()).into_response()
                    } else {
                        (StatusCode::NOT_FOUND, Json(json!({"id":"app.user.get_by_username.app_error","status_code":404}))).into_response()
                    }
                }
                _ if target
                    == format!(
                        "/api/v4/bots/{}?include_deleted=true",
                        self.user["id"].as_str().unwrap()
                    ) =>
                {
                    Json(self.bot.clone()).into_response()
                }
                _ => {
                    self.unexpected = true;
                    StatusCode::BAD_REQUEST.into_response()
                }
            }
        };
        (response, delay)
    }
}

struct Site {
    args: CreateBot,
    server: tokio::task::JoinHandle<()>,
    state: Arc<Mutex<State>>,
    client: reqwest::Client,
    root: String,
}

impl Site {
    async fn new() -> Self {
        let directory =
            std::env::temp_dir().join(format!("oe-mattermost-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let token = directory.join("fixture.token");
        fs::write(&token, format!("{TOKEN}\n")).unwrap();
        fs::set_permissions(&token, fs::Permissions::from_mode(0o600)).unwrap();
        let state = Arc::new(Mutex::new(State {
            human: json!({"id":OWNER,"username":"ops-manager","delete_at":0,"roles":"system_user","private":TOKEN}),
            user: json!({"id":USER,"username":"oe-support","roles":"system_user","is_bot":true,"delete_at":0}),
            bot: json!({"user_id":USER,"owner_id":OWNER,"username":"oe-support","display_name":"Support",
                "description":"Triage","delete_at":0,"system_owned":false}),
            visible: false,
            lookup: None,
            reply: Reply::Created,
            posts: 0,
            reads: 0,
            unexpected: false,
            directory: directory.clone(),
        }));
        let shared = state.clone();
        let app = Router::new().fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, bytes: Bytes| {
                let shared = shared.clone();
                async move {
                    let (reply, delay) = shared.lock().unwrap().handle(method, uri, headers, bytes);
                    if delay {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                    reply
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let args = CreateBot {
            approved_server: "https://chat.example.org".into(),
            operator_id: OWNER.into(),
            token_file: token,
            journal_dir: directory,
            username: "oe-support".into(),
            display_name: "Support".into(),
            description: "Triage".into(),
            confirm_create_sha256: None,
        };
        let client = transport::client()
            .timeout(Duration::from_millis(600))
            .build()
            .unwrap();
        Self {
            args,
            server,
            state,
            client,
            root,
        }
    }

    fn edit(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.lock().unwrap());
    }
    async fn check(&self) -> Result<Value> {
        provision(&self.args, &self.client, &self.root).await
    }
    async fn approve(&mut self) {
        let review = self.check().await.unwrap();
        assert_eq!(review["status"], "review_required");
        assert_eq!(
            review["plan"]["url"],
            "https://chat.example.org/api/v4/bots"
        );
        assert!(!review.to_string().contains(TOKEN));
        self.args.confirm_create_sha256 =
            Some(review["create_sha256"].as_str().unwrap().to_owned());
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        self.server.abort();
        let _ = fs::remove_dir_all(&self.args.journal_dir);
    }
}

#[tokio::test]
async fn review_binds_server_and_fields_and_parallel_confirmation_writes_once() {
    let mut site = Site::new().await;
    site.approve().await;
    assert_eq!(fs::read_dir(&site.args.journal_dir).unwrap().count(), 1);
    site.args.display_name.push('!');
    assert!(site.check().await.is_err());
    site.args.display_name.pop();
    site.args.approved_server.push_str("/other");
    assert!(site.check().await.is_err());
    site.args.approved_server = "https://chat.example.org".into();
    site.edit(|s| assert_eq!((s.posts, s.reads), (0, 2)));
    let (a, b) = tokio::join!(site.check(), site.check());
    assert!([a, b].into_iter().any(|result| {
        result.is_ok_and(|v| v["status"] == "created_verified" && v["bot_user_id"] == USER)
    }));
    assert_eq!(
        site.check().await.unwrap()["status"],
        "observed_after_attempt"
    );
    site.args.confirm_create_sha256 = None;
    assert_eq!(site.check().await.unwrap()["bot_user_id"], USER);
    for entry in fs::read_dir(&site.args.journal_dir).unwrap().flatten() {
        if entry.path() == site.args.token_file {
            continue;
        }
        assert_eq!(
            entry.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!fs::read_to_string(entry.path()).unwrap().contains(TOKEN));
    }
    site.edit(|s| {
        assert_eq!(s.posts, 1);
        assert!(!s.unexpected);
        s.user["id"] = json!(OTHER);
        s.bot["user_id"] = json!(OTHER);
    });
    assert!(site.check().await.is_err());
    site.edit(|s| assert_eq!(s.posts, 1));
}

#[tokio::test]
async fn a_lost_reply_or_provider_error_is_read_back_without_repeating_the_post() {
    for reply in [Reply::Lost, Reply::ErrorAfterSave] {
        let mut site = Site::new().await;
        site.approve().await;
        site.edit(|s| s.reply = reply);
        let result = site.check().await.unwrap();
        assert_eq!(result["status"], "observed_after_unconfirmed_post");
        assert_eq!(result["bot_user_id"], USER);
        assert!(!result.to_string().contains(TOKEN));
        assert_eq!(
            site.check().await.unwrap()["status"],
            "observed_after_attempt"
        );
        site.edit(|s| assert_eq!(s.posts, 1));
    }
}

#[tokio::test]
async fn missing_or_contradictory_receipts_never_release_the_claim() {
    for reply in [Reply::Rejected, Reply::WrongOwner] {
        let mut site = Site::new().await;
        site.approve().await;
        site.edit(|s| s.reply = reply);
        for _ in 0..2 {
            let failure = site.check().await.unwrap_err();
            assert!(!format!("{failure:#}").contains(TOKEN));
        }
        site.args.confirm_create_sha256 = None;
        site.args.description = "A new purpose".into();
        assert!(site.check().await.is_err());
        site.edit(|s| assert_eq!(s.posts, 1));
    }
}

#[tokio::test]
async fn deny_invalid_actors_existing_names_and_ambiguous_reads() {
    let mut site = Site::new().await;
    site.approve().await;
    for (field, value) in [
        ("is_bot", json!(true)),
        ("id", json!(OTHER)),
        ("delete_at", json!(5)),
        ("roles", json!("system_guest")),
    ] {
        let prior = site.state.lock().unwrap().human.clone();
        site.edit(|s| s.human[field] = value);
        assert!(site.check().await.is_err());
        site.edit(|s| s.human = prior);
    }
    site.edit(|s| s.visible = true);
    assert!(site.check().await.is_err());
    site.edit(|s| s.visible = false);
    for status in [
        StatusCode::NOT_FOUND,
        StatusCode::FORBIDDEN,
        StatusCode::TEMPORARY_REDIRECT,
    ] {
        site.edit(|s| s.lookup = Some(status));
        let error = site.check().await.unwrap_err();
        assert!(!format!("{error:#}").contains(TOKEN));
    }
    site.edit(|s| {
        assert_eq!(s.posts, 0);
        assert!(!s.unexpected);
    });
}

#[tokio::test]
async fn recheck_current_owner_role_lifecycle_and_exact_bot_properties() {
    let mut site = Site::new().await;
    site.approve().await;
    site.edit(|s| s.user["roles"] = json!("system_user system_post_all"));
    assert!(site.check().await.is_err());
    site.edit(|s| s.user["roles"] = json!("system_user"));
    for (key, value) in [
        ("description", json!("Other")),
        ("display_name", json!("Another")),
        ("username", json!("someone-else")),
        ("user_id", json!(OTHER)),
        ("owner_id", json!(OTHER)),
        ("system_owned", json!(true)),
        ("delete_at", json!(4)),
    ] {
        let prior = site.state.lock().unwrap().bot.clone();
        site.edit(|s| s.bot[key] = value);
        assert!(site.check().await.is_err());
        site.edit(|s| s.bot = prior);
    }
    site.edit(|s| s.user["is_bot"] = json!(false));
    assert!(site.check().await.is_err());
    site.edit(|s| assert_eq!(s.posts, 1));
}

#[tokio::test]
async fn invalid_server_private_files_and_identifiers_fail_before_authentication() {
    let mut site = Site::new().await;
    for base in [
        "http://chat.example.org",
        "https://user@chat.example.org",
        "https://chat.example.org/../other",
        "https://chat.example.org/%2e%2e/sub",
        "https://chat.example.org/#fragment",
        "https://chat.example.org/?query",
        "https://chat.example.org/",
        "https://chat.example.org.",
        "https://chat.example.org:443",
    ] {
        site.args.approved_server = base.into();
        assert!(site.check().await.is_err(), "{base}");
    }
    site.args.approved_server = "https://chat.example.org:8443/mattermost".into();
    assert!(site.args.review().is_ok());
    for name in [
        "..",
        "Channel",
        "channel",
        "system-bot",
        "/me",
        "name?query",
        "user/other",
    ] {
        site.args.username = name.into();
        assert!(site.check().await.is_err(), "{name}");
    }
    site.args.username = "oe-support".into();
    let token = site.args.token_file.clone();
    site.args.token_file = site.args.journal_dir.join("linked-token");
    std::os::unix::fs::symlink(&token, &site.args.token_file).unwrap();
    assert!(site.check().await.is_err());
    site.args.token_file = token;
    fs::set_permissions(&site.args.token_file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(site.check().await.is_err());
    fs::set_permissions(&site.args.token_file, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&site.args.token_file, "fixture\nsecond-line").unwrap();
    assert!(site.check().await.is_err());
    fs::write(&site.args.token_file, TOKEN).unwrap();
    fs::set_permissions(&site.args.journal_dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(site.check().await.is_err());
    site.edit(|s| assert_eq!((s.reads, s.posts), (0, 0)));
}

#[tokio::test]
async fn crash_before_dispatch_and_torn_claim_never_enable_a_second_submission() {
    let mut site = Site::new().await;
    site.approve().await;
    let (plan, approval) = site.args.review().unwrap();
    let journal = journal::Journal::open(&site.args).unwrap();
    journal
        .reserve(&json!({"plan":plan,"create_sha256":approval}))
        .unwrap();
    // Simulate stopping after fsync, before any network write. There is
    // no way to tell this apart from delayed provider visibility.
    assert!(site.check().await.is_err());
    site.args.confirm_create_sha256 = None;
    assert!(site.check().await.is_err());
    let marker = fs::read_dir(&site.args.journal_dir)
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().ends_with(".attempt.json"))
        .unwrap()
        .path();
    fs::write(&marker, b"{").unwrap();
    site.args.confirm_create_sha256 = Some(approval);
    assert!(site.check().await.is_err());
    assert_eq!(fs::read(&marker).unwrap(), b"{");
    site.edit(|s| assert_eq!(s.posts, 0));
}
