//! Operator-only inspection. Rocket.Chat saves a new account before applying
//! active=false, and deactivation can send a separate email. Never POST here.
use anyhow::{Result, anyhow, ensure};
use openemployee_store::rocket_chat::{valid_id, valid_origin};
use reqwest::{Client, StatusCode, header::HeaderValue};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};
use zeroize::Zeroizing;

pub(super) mod intake;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

#[derive(clap::Args)]
pub(super) struct Args {
    #[command(subcommand)]
    operation: Operation,
}

#[derive(clap::Subcommand)]
enum Operation {
    /// Review locally, then check an existing inactive bot using only GET requests.
    VerifyBot(VerifyBot),
}

#[derive(clap::Args)]
struct VerifyBot {
    /// Exact trusted HTTPS origin, e.g. https://chat.example.org (no trailing slash).
    #[arg(long)]
    approved_server: String,
    /// Rocket.Chat user ID of the active human workspace administrator.
    #[arg(long)]
    operator_id: String,
    /// Existing local bot account's user ID.
    #[arg(long)]
    bot_id: String,
    /// Exact bot username, without a leading @.
    #[arg(long)]
    username: String,
    /// Administrator's private token file (mode 0400 or 0600). Omit for offline review.
    #[arg(long, requires = "confirm")]
    token_file: Option<PathBuf>,
    /// Exact review_sha256 for the server, operator, account and reads.
    #[arg(long, requires = "token_file")]
    confirm: Option<String>,
}

fn valid_username(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

impl VerifyBot {
    fn paths(&self) -> [String; 4] {
        [
            "/api/v1/me".to_owned(),
            format!("/api/v1/users.info?userId={}", self.operator_id),
            format!(
                "/api/v1/users.info?userId={}&includeUserRooms=true",
                self.bot_id
            ),
            format!(
                "/api/v1/users.info?username={}&includeUserRooms=true",
                self.username
            ),
        ]
    }

    fn review(&self) -> Result<(Value, String)> {
        ensure!(
            valid_origin(&self.approved_server),
            "use a canonical HTTPS DNS origin without credentials, path, query or fragment"
        );
        ensure!(
            valid_id(&self.operator_id)
                && valid_id(&self.bot_id)
                && self.operator_id != self.bot_id,
            "use distinct Rocket.Chat operator and bot IDs of 8-64 ASCII letters and digits"
        );
        ensure!(
            valid_username(&self.username),
            "expected an exact local Rocket.Chat username"
        );
        let mut plan = json!({
            "operation": "rocket_chat.verify_inactive_bot.v1",
            "server": self.approved_server, "operator_id": self.operator_id,
            "bot_id": self.bot_id, "username": self.username,
            "required_bot": {"active":false, "roles":["bot"], "rooms":[]},
            "method": "GET",
            "paths": self.paths()
        });
        plan.sort_all_objects();
        let digest = hex::encode(Sha256::digest(serde_json::to_vec(&plan)?));
        Ok((plan, digest))
    }
}

fn token(path: &Path) -> Result<HeaderValue> {
    let prior = fs::symlink_metadata(path)?;
    ensure!(
        prior.is_file(),
        "use a regular Rocket.Chat token file, not a link"
    );
    let file = fs::File::open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && (meta.dev(), meta.ino()) == (prior.dev(), prior.ino())
            && meta.nlink() == 1
            && matches!(meta.mode() & 0o7777, 0o400 | 0o600)
            && meta.len() <= 4096,
        "use one private Rocket.Chat token file (0400 or 0600)"
    );
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(4097).read_to_end(&mut bytes)?;
    let raw = bytes
        .strip_suffix(b"\r\n")
        .or_else(|| bytes.strip_suffix(b"\n"))
        .unwrap_or(&bytes);
    ensure!(
        !raw.is_empty() && bytes.len() <= 4096 && raw.iter().all(u8::is_ascii_graphic),
        "expected one Rocket.Chat access token"
    );
    let mut auth =
        HeaderValue::from_bytes(raw).map_err(|_| anyhow!("invalid Rocket.Chat token"))?;
    auth.set_sensitive(true);
    Ok(auth)
}

#[derive(Deserialize)]
struct User {
    #[serde(rename = "_id")]
    id: String,
    username: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    active: bool,
    roles: Vec<String>,
    #[serde(default)]
    federated: bool,
    rooms: Option<Vec<IgnoredAny>>,
}

#[derive(Deserialize)]
struct Me {
    success: bool,
    #[serde(flatten)]
    account: User,
}

#[derive(Deserialize)]
struct Info {
    success: bool,
    user: User,
}

impl User {
    fn is_admin(&self, expected: &str) -> bool {
        self.id == expected
            && self.active
            && !self.federated
            && valid_username(&self.username)
            && self.roles.iter().any(|role| role == "admin")
            && self
                .roles
                .iter()
                .all(|role| matches!(role.as_str(), "admin" | "user"))
    }

    fn check_bot(&self, plan: &VerifyBot) -> Result<()> {
        ensure!(
            self.id == plan.bot_id && self.username == plan.username,
            "Rocket.Chat bot identity changed or does not match the review"
        );
        ensure!(
            !self.active
                && !self.federated
                && self.roles == ["bot"]
                && matches!(self.kind.as_deref(), Some("bot" | "user")),
            "expected an inactive local account with only the bot role"
        );
        ensure!(
            self.rooms.as_ref().is_some_and(Vec::is_empty),
            "cannot confirm empty Rocket.Chat room membership; check permissions and subscriptions"
        );
        Ok(())
    }
}

struct Server<'a> {
    base: &'a str,
    operator: &'a str,
    token: HeaderValue,
    client: Client,
}

impl Server<'_> {
    async fn read<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        const LIMIT: usize = 128 * 1024;
        let mut response = self
            .client
            .get(format!("{}{path}", self.base))
            .header("X-User-Id", self.operator)
            .header("X-Auth-Token", self.token.clone())
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|_| anyhow!("Rocket.Chat request failed"))?;
        ensure!(
            response.status() == StatusCode::OK
                && response
                    .headers()
                    .get("content-type")
                    .and_then(|h| h.to_str().ok())
                    .and_then(|h| h.split(';').next())
                    .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json")),
            "Rocket.Chat did not return the requested JSON; check the server and operator permissions"
        );
        let mut bytes = Zeroizing::new(Vec::new());
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| anyhow!("incomplete Rocket.Chat response"))?
        {
            ensure!(
                chunk.len() <= LIMIT - bytes.len(),
                "Rocket.Chat response too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes)
            .map_err(|_| anyhow!("incomplete Rocket.Chat account details"))
    }

    async fn account(&self, path: &str) -> Result<User> {
        let info: Info = self.read(path).await?;
        ensure!(info.success, "Rocket.Chat user lookup failed");
        Ok(info.user)
    }
}

async fn inspect(
    args: &VerifyBot,
    #[cfg(test)] fixture: Option<std::net::SocketAddr>,
) -> Result<Value> {
    let (plan, digest) = args.review()?;
    let (file, confirm) = match (&args.token_file, &args.confirm) {
        (None, None) => {
            return Ok(json!({"status":"review_required","review_sha256":digest,"plan":plan}));
        }
        (Some(file), Some(confirm)) => (file, confirm),
        _ => {
            anyhow::bail!("provide both --token-file and --confirm, or neither for offline review")
        }
    };
    ensure!(
        confirm == &digest,
        "Rocket.Chat review has changed; inspect a new plan"
    );
    let base = &args.approved_server;
    #[cfg(test)]
    let test_url;
    #[cfg(test)]
    let base = if let Some(addr) = fixture {
        ensure!(addr.ip().is_loopback(), "expected a loopback fixture");
        test_url = format!("http://{addr}");
        &test_url
    } else {
        base
    };
    let server = Server {
        base,
        operator: &args.operator_id,
        token: token(file)?,
        client: Client::builder()
            .https_only(!cfg!(test))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| anyhow!("Rocket.Chat client unavailable"))?,
    };
    let [me, operator, id, username] = args.paths();
    let current: Me = server.read(&me).await?;
    ensure!(
        current.success
            && current.account.is_admin(&args.operator_id)
            && current
                .account
                .kind
                .as_deref()
                .is_none_or(|kind| kind == "user"),
        "Rocket.Chat did not confirm the reviewed administrator"
    );
    // /me does not guarantee the account type. Require it on the ID lookup.
    let human = server.account(&operator).await?;
    ensure!(
        human.is_admin(&args.operator_id)
            && human.kind.as_deref() == Some("user")
            && human.username == current.account.username
            && human.username != args.username,
        "expected the same active, local human administrator"
    );
    let by_id = server.account(&id).await?;
    by_id.check_bot(args)?;
    let by_name = server.account(&username).await?;
    by_name.check_bot(args)?;
    ensure!(
        by_id.kind == by_name.kind,
        "Rocket.Chat bot type changed during verification"
    );
    Ok(json!({
        "status":"verified_inactive_bot", "review_sha256":digest,
        "checked_at": chrono::Utc::now(), "plan":plan,
    }))
}

pub(super) async fn run(args: Args) -> Result<()> {
    let Operation::VerifyBot(plan) = args.operation;
    let result = inspect(
        &plan,
        #[cfg(test)]
        None,
    )
    .await?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
