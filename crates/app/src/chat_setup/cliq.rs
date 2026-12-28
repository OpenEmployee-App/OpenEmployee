//! Operator-only registration of a private Zoho Cliq bot. No handlers,
//! channel associations, subscriptions, messages or inbound transport.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub(super) mod intake;
mod journal;
mod online;
mod provider;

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
    /// Read the expected creator's Zoho subject and active Cliq organization.
    Identify {
        #[arg(long)]
        region: Region,
        /// Numeric user ID shown on your own Cliq profile.
        #[arg(long)]
        operator_id: String,
        #[arg(long)]
        user_access_token_file: PathBuf,
    },
    /// Print the exact inert, creator-only bot request without contacting Zoho.
    Preview(Plan),
    /// Submit one reviewed registration and verify the resulting private bot.
    Create {
        #[command(flatten)]
        access: Access,
        /// SHA-256 printed by preview.
        #[arg(long)]
        confirm: String,
    },
    /// Reconcile using provider GETs only. Save the verified identity locally.
    Check {
        #[command(flatten)]
        access: Access,
        /// Numeric ID from the bot profile, without its b- prefix.
        #[arg(long)]
        bot_id: String,
    },
}

#[derive(clap::Args)]
struct Access {
    /// Exact preview output, kept in a single private setup directory (0700).
    #[arg(long)]
    preview: PathBuf,
    /// Private file with only a user OAuth access token (0600).
    #[arg(long)]
    user_access_token_file: PathBuf,
}

// Only regions documented by both Cliq and Zoho Accounts. Never accept a
// custom root or let a network path select the tenant.
#[derive(Clone, Copy, clap::ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Region {
    Us,
    Eu,
    In,
    Au,
    Jp,
    Ca,
    Sa,
    Uk,
}

impl Region {
    fn suffix(self) -> &'static str {
        match self {
            Self::Us => "zoho.com",
            Self::Eu => "zoho.eu",
            Self::In => "zoho.in",
            Self::Au => "zoho.com.au",
            Self::Jp => "zoho.jp",
            Self::Ca => "zohocloud.ca",
            Self::Sa => "zoho.sa",
            Self::Uk => "zoho.uk",
        }
    }
    fn accounts(self) -> String {
        format!("https://accounts.{}", self.suffix())
    }
    fn cliq(self) -> String {
        format!("https://cliq.{}", self.suffix())
    }
}

#[derive(clap::Args, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    /// Zoho data center for both Accounts and Cliq.
    #[arg(long)]
    region: Region,
    /// Numeric Cliq organization_id (not zoid or a network ID).
    #[arg(long)]
    organization_id: String,
    /// Numeric Cliq user ID (ZUID) of the bot creator.
    #[arg(long)]
    operator_id: String,
    /// Stable Zoho OpenID subject, treated as opaque and never split into IDs.
    #[arg(long)]
    operator_subject: String,
    /// Unique display name, 1-20 characters.
    #[arg(long)]
    name: String,
    /// What the bot is for, 1-300 characters.
    #[arg(long)]
    description: String,
}

fn numeric(raw: &str) -> bool {
    (1..=32).contains(&raw.len())
        && !raw.starts_with('0')
        && raw.bytes().all(|b| b.is_ascii_digit())
}

fn subject(raw: &str) -> bool {
    (1..=255).contains(&raw.len())
        && raw
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

impl Plan {
    fn review(&self) -> Result<Value> {
        ensure!(
            numeric(&self.operator_id)
                && numeric(&self.organization_id)
                && subject(&self.operator_subject),
            "use the exact numeric Cliq user and organization IDs and the Zoho subject"
        );
        for (s, limit) in [(&self.name, 20), (&self.description, 300)] {
            ensure!(
                (1..=limit).contains(&s.chars().count())
                    && s.trim() == s
                    && !s.chars().any(char::is_control),
                "use a Cliq name of 1-20 characters and description of 1-300 without control characters"
            );
        }
        let review = json!({
            "version":1,"plan":self,
            "operator_url":format!("{}/oauth/v2/userinfo",self.region.accounts()),
            "membership_url":format!("{}/api/v2/users/{}",self.region.cliq(),self.operator_id),
            "method":"POST","url":format!("{}/api/v3/bots",self.region.cliq()),
            "request":{
                "name":self.name,"description":self.description,"scope":"personal",
                "execution_type":"deluge","channel_participation":[],"calls":"disabled",
            },
            "audience":"Creator only. Do not share this bot or associate it with any channel during setup.",
            "limits":"No handlers, scripts, outbound calls, channel participation, or OpenEmployee intake. Cliq assigns the permanent bot ID and unique name.",
        });
        Ok(
            json!({"sha256":hex::encode(Sha256::digest(serde_json::to_vec(&review)?)),"review":review}),
        )
    }
}

pub(super) async fn run(args: Args) -> Result<()> {
    let result = match args.operation {
        Operation::Identify {
            region,
            operator_id,
            user_access_token_file,
        } => online::identify(region, &operator_id, &user_access_token_file, None).await?,
        Operation::Preview(plan) => plan.review()?,
        Operation::Create { access, confirm } => {
            online::execute(&access, online::Mode::Create(&confirm), None).await?
        }
        Operation::Check { access, bot_id } => {
            online::execute(&access, online::Mode::Check(&bot_id), None).await?
        }
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
