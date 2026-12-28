//! Operator provisioning only. No LINE WORKS credentials are retained here
//! and registering a bot never installs an OpenEmployee chat receiver.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::PathBuf};
use url::Url;

mod journal;
mod online;
mod provider;
use online::Mode;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

const API: &str = "https://www.worksapis.com/v1.0";

#[derive(clap::Args)]
pub(super) struct Args {
    #[command(subcommand)]
    operation: Operation,
}

#[derive(clap::Subcommand)]
enum Operation {
    /// Review one tenant registration offline. Save stdout in a private setup directory.
    Preview(Plan),
    /// Register the reviewed tenant bot once. Does not enable any domain.
    Register(Write),
    /// Review a separate hidden, selected-members-only registration in one domain.
    DomainPreview {
        /// The exact saved output of preview.
        #[arg(long)]
        registration: PathBuf,
        /// Numeric provider bot ID verified after tenant registration.
        #[arg(long)]
        bot_id: i64,
    },
    /// Enable the reviewed domain as hidden and selected-members only.
    EnableDomain(Write),
    /// Verify the bot and domain via GETs. Record a matching bot ID locally.
    Check(Access),
}

#[derive(clap::Args)]
struct Access {
    /// Exact saved preview in the same private setup directory (0700).
    #[arg(long)]
    preview: PathBuf,
    /// Active administrator's LINE WORKS user OAuth token file (0600).
    #[arg(long)]
    user_access_token_file: PathBuf,
}

#[derive(clap::Args)]
struct Write {
    #[command(flatten)]
    access: Access,
    /// SHA-256 from this step's reviewed plan.
    #[arg(long)]
    confirm: String,
}

#[derive(clap::Args, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    /// The operator's globally unique primary domain ID. This anchors the tenant.
    #[arg(long)]
    domain_id: i64,
    /// Exact LINE WORKS user ID of the active domain admin, not an email address.
    #[arg(long)]
    operator_id: String,
    #[arg(long)]
    bot_name: String,
    #[arg(long)]
    description: String,
    /// Customer-hosted HTTPS image. LINE WORKS recommends a 640 x 640 PNG.
    #[arg(long)]
    photo_url: String,
    /// Optional customer-operated HTTPS receiver. Omitting it disables callbacks.
    #[arg(long)]
    callback_url: Option<String>,
}

fn web_url(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    raw.len() <= 1000
        && url.as_str() == raw
        && url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.port().is_none()
        && url
            .path()
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/-._~".contains(&c))
        && url.domain().is_some_and(|host| {
            host.len() <= 253
                && host.contains('.')
                && !host.ends_with(".localhost")
                && host.split('.').all(|part| {
                    (1..=63).contains(&part.len())
                        && !part.starts_with('-')
                        && !part.ends_with('-')
                        && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
        })
}

impl Plan {
    fn bot(&self) -> Result<Value> {
        ensure!(
            (1..=i64::from(i32::MAX)).contains(&self.domain_id),
            "use the primary numeric LINE WORKS domain ID"
        );
        ensure!(
            (1..=128).contains(&self.operator_id.len())
                && !self.operator_id.eq_ignore_ascii_case("me")
                && self
                    .operator_id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)),
            "use the administrator's exact LINE WORKS resource ID"
        );
        for label in [&self.bot_name, &self.description] {
            ensure!(
                (1..=100).contains(&label.chars().count())
                    && label.trim() == label
                    && !label.chars().any(char::is_control),
                "use a bot name and description of 1 to 100 characters each"
            );
        }
        ensure!(
            web_url(&self.photo_url) && self.callback_url.as_deref().is_none_or(web_url),
            "use canonical public HTTPS URLs without credentials, query strings, fragments or encoded paths"
        );
        let mut body = json!({
            "botName":self.bot_name,"description":self.description,"photoUrl":self.photo_url,
            "administrators":[self.operator_id],"allowDomains":[self.domain_id],
            "enableGroupJoin":false, "enableCallback":self.callback_url.is_some(),
            "channelEvents":["message"],"callbackEvents":["text"],
        });
        if let Some(url) = &self.callback_url {
            body["callbackUrl"] = json!(url);
        }
        Ok(body)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    plan: Plan,
    bot_id: Option<i64>,
}

impl Target {
    fn review(&self) -> Result<Value> {
        let bot = self.plan.bot()?;
        let (operation, url, request, limits) = match self.bot_id {
            None => (
                "register",
                format!("{API}/bots"),
                bot.clone(),
                "Registers in the tenant only. One allowed domain, one administrator, no groups. A separate review is required before domain registration.",
            ),
            Some(id) => {
                ensure!(id > 0, "use a positive LINE WORKS bot ID");
                (
                    "enable-domain",
                    format!("{API}/bots/{id}/domains/{}", self.plan.domain_id),
                    json!({"visible":false,"allowToSelectedMember":true}),
                    "Hidden, selected members only. No members are added and no messages are sent.",
                )
            }
        };
        let review = json!({
            "version":1,"target":self,"operation":operation,"method":"POST","url":url,
            "request":request,"required_bot":bot,"limits":limits,
            "operator_check":"The signed-in administrator must match this user ID and primary domain ID.",
            "receiver":"No native OpenEmployee intake. You operate any callback and verify its events.",
        });
        let digest = hex::encode(Sha256::digest(serde_json::to_vec(&review)?));
        Ok(json!({"review":review,"sha256":digest}))
    }

    fn load(path: &std::path::Path) -> Result<(Self, Value)> {
        let mut raw = vec![];
        let f = File::open(path)?;
        ensure!(f.metadata()?.is_file(), "use a regular preview file");
        f.take(65537).read_to_end(&mut raw)?;
        ensure!(raw.len() <= 65536, "preview too large");
        let mut value: Value = serde_json::from_slice(&raw)
            .map_err(|_| anyhow::anyhow!("invalid LINE WORKS preview"))?;
        let target: Self = serde_json::from_value(
            value
                .pointer_mut("/review/target")
                .context("missing review target")?
                .take(),
        )
        .map_err(|_| anyhow::anyhow!("invalid LINE WORKS target"))?;
        let expected = target.review()?;
        ensure!(
            raw.strip_suffix(b"\n").unwrap_or(&raw) == serde_json::to_vec_pretty(&expected)?,
            "the saved LINE WORKS preview changed; review a new plan"
        );
        Ok((target, expected))
    }
}

pub(super) async fn run(args: Args) -> Result<()> {
    let result = match args.operation {
        Operation::Preview(plan) => Target { plan, bot_id: None }.review()?,
        Operation::Register(action) => {
            online::execute(&action.access, Mode::Register(&action.confirm), API).await?
        }
        Operation::EnableDomain(action) => {
            online::execute(&action.access, Mode::Enable(&action.confirm), API).await?
        }
        Operation::Check(access) => online::execute(&access, Mode::Check, API).await?,
        Operation::DomainPreview {
            registration,
            bot_id,
        } => {
            let (mut target, _) = Target::load(&registration)?;
            ensure!(
                target.bot_id.is_none(),
                "start with the tenant registration preview"
            );
            target.bot_id = Some(bot_id);
            target.review()?
        }
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
