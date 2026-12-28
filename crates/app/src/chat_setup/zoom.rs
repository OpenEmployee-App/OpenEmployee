//! Prepare a general app for the native or an external Team Chat receiver.
//! Marketplace registration never installs the app or grants task access.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use url::Url;

pub(super) mod intake;
mod online;

const ROOT: &str = "https://api.zoom.us/v2";

#[derive(clap::Args)]
pub(crate) struct Args {
    #[command(subcommand)]
    operation: Operation,
}

#[derive(clap::Subcommand)]
enum Operation {
    /// Print only the JSON file for Marketplace > Developer > Build from an app manifest.
    Manifest(App),
    /// Review a proposed creation offline. Save stdout in a private directory.
    Preview(Plan),
    /// Validate, create once, then verify. Keep the attempt record with the preview.
    Create {
        #[command(flatten)]
        access: Access,
        /// SHA-256 of the reviewed plan. Confirm there is no existing app first.
        #[arg(long)]
        confirm: String,
    },
    /// Compare a specific unpublished app against a saved preview, using GETs only.
    Check {
        #[command(flatten)]
        access: Access,
        /// Existing Zoom Marketplace app ID (not the OAuth client ID).
        #[arg(long)]
        app_id: String,
    },
}

#[derive(clap::Args)]
struct Access {
    /// Unmodified preview output in a private, persistent setup directory (0700).
    #[arg(long)]
    preview: PathBuf,
    /// Private file (0600) with the reviewed operator's Zoom OAuth access token.
    #[arg(long)]
    user_access_token_file: PathBuf,
}

#[derive(clap::Args, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct App {
    /// Distinct Marketplace name, up to 50 characters.
    #[arg(long)]
    app_name: String,
    #[arg(long)]
    company_name: String,
    /// Developer responsible for this app.
    #[arg(long)]
    contact_name: String,
    #[arg(long)]
    contact_email: String,
    /// Team Chat slash command without the slash, e.g. "helpdesk".
    #[arg(long)]
    command: String,
    /// Your OpenEmployee Zoom Chat callback or an independently operated HTTPS handler.
    #[arg(long)]
    customer_bot_endpoint: String,
    /// Separate exact HTTPS redirect on the same origin for local installation.
    #[arg(long)]
    oauth_redirect_uri: String,
}

#[derive(clap::Args, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    /// Zoom account ID expected in the operator's /users/me profile.
    #[arg(long)]
    account_id: String,
    /// Zoom user ID of the operator authorizing the creation.
    #[arg(long)]
    operator_id: String,
    #[command(flatten)]
    app: App,
}

fn opaque_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

fn domain(s: &str) -> bool {
    s.len() <= 253
        && s.contains('.')
        && !s.ends_with(".localhost")
        && s.rsplit('.')
            .next()
            .is_some_and(|tld| tld.bytes().any(|c| c.is_ascii_alphabetic()))
        && s.split('.').all(|part| {
            (1..=63).contains(&part.len())
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

fn endpoint(s: &str) -> Result<Url> {
    let u = Url::parse(s).map_err(|_| anyhow::anyhow!("invalid Zoom callback URL"))?;
    ensure!(
        s.len() <= 2048
            && u.as_str() == s
            && u.scheme() == "https"
            && u.domain().is_some_and(domain)
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
            && u.path()
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"/-._~".contains(&c))
            && !u.path().contains("//"),
        "use canonical HTTPS URLs on a DNS name, without credentials, queries, fragments or encoded paths"
    );
    Ok(u)
}

impl App {
    fn manifest(&self) -> Result<Value> {
        for (value, max) in [
            (&self.app_name, 50),
            (&self.company_name, 128),
            (&self.contact_name, 128),
        ] {
            ensure!(
                (1..=max).contains(&value.chars().count())
                    && value.trim() == value
                    && value
                        .chars()
                        .all(|c| c.is_alphanumeric() || " .,&()-'".contains(c)),
                "invalid Zoom app, company or developer name"
            );
        }
        ensure!(
            self.contact_email
                .split_once('@')
                .is_some_and(|(local, host)| {
                    self.contact_email.len() <= 254
                        && (1..=64).contains(&local.len())
                        && !local.starts_with('.')
                        && !local.ends_with('.')
                        && !local.contains("..")
                        && local
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"_.+-".contains(&c))
                        && domain(host)
                }),
            "invalid Zoom developer email"
        );
        ensure!(
            (1..=32).contains(&self.command.len())
                && self.command.as_bytes()[0].is_ascii_lowercase()
                && self
                    .command
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
            "use a lower-case command without the slash, starting with a letter"
        );
        let bot = endpoint(&self.customer_bot_endpoint)?;
        if let Some(suffix) = bot.path().strip_prefix("/api/v1/ingress/zoom-chat/") {
            let id = uuid::Uuid::parse_str(suffix)
                .map_err(|_| anyhow::anyhow!("invalid Zoom Chat connection ID"))?;
            let expected =
                openemployee_store::zoom_chat::endpoint(&bot.origin().ascii_serialization(), id)?;
            ensure!(
                self.customer_bot_endpoint == expected,
                "use the exact OpenEmployee Zoom Chat callback"
            );
        }
        let redirect = endpoint(&self.oauth_redirect_uri)?;
        ensure!(
            bot.origin() == redirect.origin()
                && bot.path().trim_end_matches('/') != redirect.path().trim_end_matches('/'),
            "use separate customer-operated bot and redirect paths on one HTTPS origin"
        );

        // Zoom Build Flow > Manifest schema > Chat subscription. The command
        // requires imchat:bot. Never copy the example's unrelated scopes.
        Ok(json!({
            "display_information":{
                "display_name":self.app_name,
                "company_name":self.company_name,
                "discover_type":"UNLISTED",
            },
            "developer_information":{
                "contact_details":[{"contact_name":self.contact_name,"contact_email":self.contact_email}],
            },
            "oauth_information":{
                "usage":"ADMIN_MANAGEMENT",
                "development_redirect_uri":self.oauth_redirect_uri,
                "oauth_allow_list":[self.oauth_redirect_uri],
                "strict_mode":true,
                "subdomain_strict_mode":true,
                "scopes":[{"scope":"imchat:bot","optional":false}],
                "scope_description":"Receive Team Chat commands and respond as the bot.",
            },
            "features":{
                "products":["ZOOM_CHAT"],
                "team_chat_subscription":{
                    "enable":true,
                    "enable_support_channel":false,
                    "slash_command":{
                        "command":self.command,
                        "development_message_url":self.customer_bot_endpoint,
                        "enable_mention":false,
                        "enable_add_to_channel":false,
                        "sender_type":"own",
                    }
                }
            }
        }))
    }
}

impl Plan {
    fn preview(&self) -> Result<Value> {
        ensure!(
            opaque_id(&self.account_id) && opaque_id(&self.operator_id),
            "use the Zoom account and user IDs, not an email address"
        );
        let app = &self.app;
        let handler = if endpoint(&app.customer_bot_endpoint)?
            .path()
            .starts_with("/api/v1/ingress/zoom-chat/")
        {
            "OpenEmployee callback path. Configure the Zoom account, bot JID, signing secret and employee routes separately. You operate the OAuth redirect."
        } else {
            "Customer-operated HTTPS endpoints. OpenEmployee does not receive or verify Team Chat events for this app."
        };
        let review = json!({
            "version":1,
            "plan":self,
            "method":"POST",
            "url":format!("{ROOT}/marketplace/apps"),
            "request":{
                "app_type":"general",
                "app_name":app.app_name,
                "company_name":app.company_name,
                "contact_name":app.contact_name,
                "contact_email":app.contact_email,
                "manifest":app.manifest()?,
            },
            "handler":handler,
            "access":"Admin-managed, development only. imchat:bot allows the bot to receive and send messages after installation.",
            "limits":"Registration only. No installation, publishing, or posting. Secure the app credentials, verify Zoom webhooks and review Local Test installation separately.",
            "confirmation":"Check Marketplace for an existing app first. Do not repeat an unconfirmed creation.",
        });
        let sha256 = hex::encode(Sha256::digest(serde_json::to_vec(&review)?));
        Ok(json!({"review":review,"sha256":sha256}))
    }
}

pub(crate) async fn run(args: Args) -> Result<()> {
    let output = match args.operation {
        Operation::Manifest(app) => app.manifest()?,
        Operation::Preview(plan) => plan.preview()?,
        Operation::Create { access, confirm } => online::create(&access, &confirm, ROOT).await?,
        Operation::Check { access, app_id } => online::check(&access, &app_id, ROOT).await?,
    };
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;
