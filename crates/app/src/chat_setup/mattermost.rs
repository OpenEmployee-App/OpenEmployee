//! Operator workstation only. No Mattermost credentials or grants go to a seat.
use anyhow::{Context, Result, anyhow, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use url::Url;

mod journal;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;
mod transport;

#[derive(clap::Args)]
pub(crate) struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Review one bot, confirm its creation, or recheck a prior attempt.
    CreateBot(CreateBot),
}

#[derive(clap::Args)]
struct CreateBot {
    /// Exact trusted HTTPS base, e.g. https://chat.example.org (no trailing slash).
    #[arg(long)]
    approved_server: String,
    /// Expected Mattermost user ID of the active human operator.
    #[arg(long)]
    operator_id: String,
    /// Private file (0600) containing that operator's access token.
    #[arg(long)]
    token_file: PathBuf,
    /// Reuse one private absolute directory (0700) for all operators and retries.
    #[arg(long)]
    journal_dir: PathBuf,
    /// Lowercase Mattermost username, starting with a letter or digit.
    #[arg(long)]
    username: String,
    #[arg(long)]
    display_name: String,
    #[arg(long, default_value = "")]
    description: String,
    /// Exact create_sha256 from review. Omit for read-only preflight or reconciliation.
    #[arg(long)]
    confirm_create_sha256: Option<String>,
}

#[derive(Deserialize)]
struct User {
    id: String,
    username: String,
    delete_at: i64,
    roles: String,
    // Mattermost omits is_bot when false.
    #[serde(default)]
    is_bot: bool,
}

#[derive(Deserialize)]
struct Bot {
    user_id: String,
    owner_id: String,
    username: String,
    display_name: String,
    #[serde(default)]
    description: String,
    delete_at: i64,
    #[serde(default)]
    system_owned: bool,
}

impl Bot {
    fn matches(&self, args: &CreateBot) -> bool {
        valid_id(&self.user_id)
            && self.user_id != args.operator_id
            && self.owner_id == args.operator_id
            && self.username == args.username
            && self.display_name == args.display_name
            && self.description == args.description
            && self.delete_at == 0
            && !self.system_owned
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 26
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn digest(value: &Value) -> Result<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(value)?)))
}

impl CreateBot {
    fn review(&self) -> Result<(Value, String)> {
        let raw = &self.approved_server;
        let base = Url::parse(raw).map_err(|_| anyhow!("expected a trusted HTTPS server"))?;
        ensure!(
            base.scheme() == "https"
                && base.has_host()
                && base.username().is_empty()
                && base.password().is_none()
                && base.query().is_none()
                && base.fragment().is_none()
                && !base.host_str().is_some_and(|s| s.ends_with('.'))
                && raw == base.as_str().trim_end_matches('/')
                && (base.path() == "/"
                    || base
                        .path()
                        .split('/')
                        .skip(1)
                        .all(|segment| !segment.is_empty()
                            && segment
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))),
            "use a canonical HTTPS server with no credentials, query, fragment or trailing slash"
        );
        ensure!(
            valid_id(&self.operator_id),
            "expected a 26-character Mattermost operator ID"
        );
        let name = &self.username;
        ensure!(
            (1..=64).contains(&name.len())
                && name.as_bytes()[0].is_ascii_alphanumeric()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
                && !matches!(
                    name.as_str(),
                    "all" | "channel" | "matterbot" | "system" | "system-bot"
                ),
            "use a non-reserved lowercase username of up to 64 characters"
        );
        let text = |s: &str, limit| {
            s.trim() == s && s.chars().count() <= limit && !s.chars().any(char::is_control)
        };
        ensure!(
            !self.display_name.is_empty()
                && text(&self.display_name, 64)
                && text(&self.description, 1024),
            "use a display name of 1-64 characters and a description up to 1024 characters without control or surrounding whitespace"
        );
        let mut plan = json!({
            "operation":"mattermost.create_bot.v1", "owner_id":self.operator_id,
            "method":"POST", "url":format!("{raw}/api/v4/bots"),
            "body":{"username":self.username,"display_name":self.display_name,"description":self.description},
            "scope":"Create a bot with the default system_user role only. No tokens, memberships or posting grants requested.",
            "provider_effect":"Mattermost may open a direct chat and send its own setup reminder to the owner."
        });
        plan.sort_all_objects();
        let approval = digest(&plan)?;
        if let Some(supplied) = &self.confirm_create_sha256 {
            ensure!(
                *supplied == approval,
                "confirmation differs from the current server, owner or bot; review again"
            );
        }
        Ok((plan, approval))
    }
}

pub(crate) async fn run(args: Args) -> Result<()> {
    let Command::CreateBot(options) = args.command;
    let client = transport::client().https_only(true).build()?;
    let result = provision(&options, &client, &options.approved_server).await?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

async fn provision(args: &CreateBot, client: &reqwest::Client, base: &str) -> Result<Value> {
    let (plan, approval) = args.review()?;
    let journal = journal::Journal::open(args)?;
    let review = json!({"plan":plan,"create_sha256":approval});
    let attempted = journal.attempted(&review)?;
    let server = transport::Server::new(client, base, &args.token_file)?;
    server.verify_operator(&args.operator_id).await?;
    let status = if attempted {
        "observed_after_attempt"
    } else {
        ensure!(
            server.find(&args.username).await?.is_none(),
            "Mattermost username already exists; an existing account cannot be adopted"
        );
        if args.confirm_create_sha256.is_none() {
            return Ok(json!({"status":"review_required","plan":plan,"create_sha256":approval}));
        }
        let request = server.prepare(&plan["body"])?;
        journal.reserve(&review)?;
        // Mattermost can create the account and subsequently fail sending
        // its owner reminder. Even an error response requires read-back.
        if let Some(bot) = server.create_once(request).await {
            if !bot.matches(args) {
                journal.identify(&approval, "conflicting-response")?;
                anyhow::bail!(
                    "conflicting Mattermost creation response; keep the attempt and investigate"
                );
            }
            journal.identify(&approval, &bot.user_id)?;
            "created_verified"
        } else {
            "observed_after_unconfirmed_post"
        }
    };
    let observed = async {
        let user = server.find(&args.username).await?.context("bot account not visible")?;
        server.verify_bot(args, &user).await?;
        journal.identify(&approval, &user.id)?;
        Ok::<_,anyhow::Error>(user.id)
    }.await.context("Mattermost creation unconfirmed. Keep the journal; check again without --confirm-create-sha256. Do not repeat creation.")?;
    Ok(json!({"status":status,"plan":plan,"create_sha256":approval,"bot_user_id":observed}))
}
