use super::*;
use axum::{
    Json, Router,
    extract::Request,
    http::{
        StatusCode,
        header::{AUTHORIZATION, USER_AGENT},
    },
    response::{IntoResponse, Response},
};
use std::{
    fs,
    io::Write,
    net::SocketAddr,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    sync::{Arc, Mutex},
};
use tokio::{net::TcpListener, task::JoinHandle};
use uuid::Uuid;

const APP: &str = "100000000000000001";
const TEAM: &str = "100000000000000002";
const GUILD: &str = "100000000000000003";
const OWNER: &str = "100000000000000004";
const ROLE: &str = "100000000000000005";
const CHANNEL: &str = "100000000000000006";
const TOKEN: &str = "fixture-only-bot-token";

fn target() -> Target {
    Target {
        application_id: APP.into(),
        bot_id: APP.into(),
        team_id: Some(TEAM.into()),
        owner_id: None,
        guild_id: GUILD.into(),
        guild_owner_id: OWNER.into(),
    }
}

fn fixture() -> [Value; 7] {
    let bot = json!({"id":APP,"bot":true,"username":"private bot name"});
    [
        json!({"id":APP,"bot":{"id":APP},"team":{"id":TEAM},"bot_public":false,
            "bot_require_code_grant":false,"flags_new":"0","flags":0,
            "integration_types_config":{"0":{"oauth2_install_params":{
                "permissions":"0","scopes":["applications.commands","bot"]}}}}),
        bot.clone(),
        json!([]),
        json!({"id":GUILD,"owner_id":OWNER,"roles":[
            {"id":GUILD,"managed":false,"permissions":"0"},
            {"id":ROLE,"managed":true,"permissions":"0","tags":{"bot_id":APP}}]}),
        json!({"user":bot,"roles":[ROLE],"pending":false}),
        json!([{"id":CHANNEL,"guild_id":GUILD,"name":"private room",
            "permission_overwrites":[{"id":OWNER,"type":1,"allow":"2048"}]}]),
        json!([]),
    ]
}

struct Site {
    token: PathBuf,
    addr: SocketAddr,
    task: JoinHandle<()>,
    log: Arc<Mutex<Vec<String>>>,
}

impl Site {
    async fn start(replies: Vec<Response>) -> Self {
        let replies = Arc::new(Mutex::new(replies.into_iter()));
        let log = Arc::new(Mutex::new(Vec::new()));
        let paths = log.clone();
        let router = Router::new().fallback(move |req: Request| {
            let replies = replies.clone();
            let paths = paths.clone();
            async move {
                paths.lock().unwrap().push(req.uri().to_string());
                assert_eq!(req.method(), "GET");
                assert_eq!(req.headers()[AUTHORIZATION], format!("Bot {TOKEN}"));
                assert!(
                    req.headers()[USER_AGENT]
                        .to_str()
                        .unwrap()
                        .starts_with("DiscordBot (")
                );
                replies
                    .lock()
                    .unwrap()
                    .next()
                    .unwrap_or_else(|| StatusCode::GONE.into_response())
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let token = std::env::temp_dir().join(format!("discord-{}", Uuid::new_v4()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&token)
            .unwrap();
        writeln!(file, "{TOKEN}").unwrap();
        Self {
            token,
            addr,
            task,
            log,
        }
    }

    async fn json(rows: [Value; 7]) -> Self {
        Self::start(rows.into_iter().map(|r| Json(r).into_response()).collect()).await
    }

    fn access(&self) -> Access {
        Access {
            target: target(),
            bot_token_file: self.token.clone(),
            confirm: target().review().unwrap().1,
        }
    }

    async fn verify(&self) -> Result<Value> {
        execute(Command::Verify(self.access()), Some(self.addr)).await
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        self.task.abort();
        fs::remove_file(&self.token).unwrap();
    }
}

#[tokio::test]
async fn reviewed_url_is_for_the_exact_guild_and_contains_no_credentials() {
    let site = Site::json(fixture()).await;
    let preview = execute(Command::Preview(target()), Some(site.addr))
        .await
        .unwrap();
    assert!(site.log.lock().unwrap().is_empty());
    assert!(preview.get("install_url").is_none());
    let checked = execute(Command::InstallUrl(site.access()), Some(site.addr))
        .await
        .unwrap();
    assert_eq!(
        preview["plan"]["install_url_sha256"],
        hex::encode(Sha256::digest(checked["install_url"].as_str().unwrap()))
    );
    assert_eq!(preview["review_sha256"], checked["review_sha256"]);
    assert_eq!(
        checked["install_url"],
        format!(
            "{AUTHORIZE}?client_id={APP}&scope=bot&permissions=0&integration_type=0&guild_id={GUILD}&disable_guild_select=true"
        )
    );
    assert_eq!(site.log.lock().unwrap().len(), 3);
    assert!(!checked.to_string().contains(TOKEN));
}

#[tokio::test]
async fn read_back_only_the_target_and_its_permissions() {
    let site = Site::json(fixture()).await;
    let result = site.verify().await.unwrap();
    assert_eq!(result["channels_checked"], 1);
    assert_eq!(result["status"], "guild_membership_checked");
    assert_eq!(
        *site.log.lock().unwrap(),
        [
            "/api/v10/applications/@me".into(),
            "/api/v10/users/@me".into(),
            format!("/api/v10/applications/{APP}/commands"),
            format!("/api/v10/guilds/{GUILD}"),
            format!("/api/v10/guilds/{GUILD}/members/{APP}"),
            format!("/api/v10/guilds/{GUILD}/channels"),
            format!("/api/v10/applications/{APP}/guilds/{GUILD}/commands"),
        ]
    );
    for private in ["private room", "private bot name", TOKEN] {
        assert!(!result.to_string().contains(private));
    }
}

#[tokio::test]
async fn changed_targets_and_unsafe_files_stop_before_network() {
    let site = Site::json(fixture()).await;
    for bad in [
        "",
        "00000000000000001",
        "-100000000000000001",
        "18446744073709551616",
        "100000000000000001&permissions=8",
        "1/../../guilds",
        OWNER,
    ] {
        let mut args = site.access();
        args.target.guild_id = bad.into();
        assert!(args.target.review().is_err());
    }
    let mut args = site.access();
    args.target.guild_id = CHANNEL.into();
    assert!(
        execute(Command::InstallUrl(args), Some(site.addr))
            .await
            .is_err()
    );
    let link = site.token.with_extension("link");
    std::os::unix::fs::symlink(&site.token, &link).unwrap();
    let mut args = site.access();
    args.bot_token_file = link.clone();
    assert!(
        execute(Command::Verify(args), Some(site.addr))
            .await
            .is_err()
    );
    fs::remove_file(link).unwrap();
    fs::set_permissions(&site.token, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(site.verify().await.is_err());
    fs::set_permissions(&site.token, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&site.token, "Bot not-a-raw-token").unwrap();
    assert!(site.verify().await.is_err());
    assert!(site.log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn do_not_offer_link_for_another_bot_or_an_enabled_app() {
    for (idx, pointer, value) in [
        (0, "/id", json!(OWNER)),
        (0, "/team/id", json!(OWNER)),
        (0, "/bot/id", json!(OWNER)),
        (0, "/bot_public", json!(true)),
        (0, "/bot_require_code_grant", json!(true)),
        (0, "/flags", json!(1 << 12)),
        (0, "/flags_new", json!("524288")),
        (0, "/integration_types_config", json!({"0":{}, "1":{}})),
        (
            0,
            "/integration_types_config/0/oauth2_install_params/permissions",
            json!("8"),
        ),
        (
            0,
            "/integration_types_config/0/oauth2_install_params/scopes",
            json!(["bot", "identify"]),
        ),
        (1, "/bot", json!(false)),
        (1, "/id", json!(TEAM)),
        (2, "", json!([{"name":"existing"}])),
    ] {
        let mut rows = fixture();
        *rows[idx].pointer_mut(pointer).unwrap() = value;
        let site = Site::json(rows).await;
        assert!(
            execute(Command::InstallUrl(site.access()), Some(site.addr))
                .await
                .is_err()
        );
        assert_eq!(site.log.lock().unwrap().len(), idx + 1);
    }
}

#[tokio::test]
async fn personal_ownership_does_not_substitute_for_a_team() {
    let mut rows = fixture();
    rows[0]["team"] = Value::Null;
    rows[0]["owner"] = json!({"id":OWNER});
    let site = Site::json(rows.clone()).await;
    assert!(site.verify().await.is_err());
    rows[4]["roles"] = json!([]);
    let site = Site::json(rows).await;
    let mut access = site.access();
    access.target.owner_id = Some(OWNER.into());
    access.target.team_id = None;
    access.confirm = access.target.review().unwrap().1;
    execute(Command::Verify(access), Some(site.addr))
        .await
        .unwrap();
}

#[tokio::test]
async fn reject_owner_changes_extra_roles_inherited_permissions_and_channel_grants() {
    for (idx, pointer, value) in [
        (3, "/id", json!(APP)),
        (3, "/owner_id", json!(TEAM)),
        (3, "/roles/0/permissions", json!("1024")),
        (3, "/roles/1/managed", json!(false)),
        (3, "/roles/1/tags/bot_id", json!(TEAM)),
        (3, "/roles/1/permissions", json!("8")),
        (4, "/roles", json!([ROLE, TEAM])),
        (4, "/roles", json!([TEAM])),
        (4, "/user/id", json!(TEAM)),
        (4, "/pending", json!(true)),
        (5, "/0/guild_id", json!(TEAM)),
        (5, "/0/permission_overwrites", Value::Null),
        (5, "/0/permission_overwrites/0/id", json!(APP)),
        (
            5,
            "/0/permission_overwrites",
            json!([{"id":ROLE,"type":0,"allow":"1024"}]),
        ),
        (
            5,
            "/0/permission_overwrites",
            json!([{"id":GUILD,"type":0,"allow":"2048"}]),
        ),
        (6, "", json!([{"id":"existing"}])),
    ] {
        let mut rows = fixture();
        *rows[idx].pointer_mut(pointer).unwrap() = value;
        let site = Site::json(rows).await;
        assert!(site.verify().await.is_err(), "{idx} {pointer}");
        // A guild role only applies after matching it to this member.
        let reads = if pointer.starts_with("/roles") {
            5
        } else {
            idx + 1
        };
        assert_eq!(site.log.lock().unwrap().len(), reads, "{idx} {pointer}");
    }
}

#[tokio::test]
async fn reads_do_not_follow_redirects_retry_or_echo_provider_content() {
    for reply in [
        (StatusCode::TEMPORARY_REDIRECT, [("location", "/other")]).into_response(),
        (StatusCode::TOO_MANY_REQUESTS, TOKEN).into_response(),
        (StatusCode::FORBIDDEN, TOKEN).into_response(),
        Json(json!({"error":TOKEN})).into_response(),
        Json(json!({"private":"x".repeat(524288)})).into_response(),
    ] {
        let site = Site::start(vec![reply]).await;
        let error = site.verify().await.unwrap_err().to_string();
        assert!(!error.contains(TOKEN));
        assert_eq!(*site.log.lock().unwrap(), ["/api/v10/applications/@me"]);
    }
}
