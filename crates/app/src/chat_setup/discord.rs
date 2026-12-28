//! Private, guild-only installation for an existing Discord app. The operator
//! approves in Discord; this process makes only authenticated GET requests.
use anyhow::{Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

mod api;
mod checks;
pub(super) mod intake;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

const AUTHORIZE: &str = "https://discord.com/oauth2/authorize";

#[derive(clap::Args)]
pub(super) struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Review the app owner, bot and target server offline.
    Preview(Target),
    /// Check the existing bot, then print a link for the operator to open in Discord.
    InstallUrl(Access),
    /// Read back the bot membership, roles, channel overrides and commands after installation.
    Verify(Access),
}

#[derive(clap::Args, Serialize)]
struct Target {
    /// Discord application (client) ID.
    #[arg(long)]
    application_id: String,
    /// Expected bot user ID, often identical to the application ID.
    #[arg(long)]
    bot_id: String,
    /// ID of the developer team that owns the application.
    #[arg(
        long,
        conflicts_with = "owner_id",
        required_unless_present = "owner_id"
    )]
    team_id: Option<String>,
    /// Individual application owner ID, only for an application without a team.
    #[arg(long, conflicts_with = "team_id", required_unless_present = "team_id")]
    owner_id: Option<String>,
    /// Exact server (guild) ID selected for the installation.
    #[arg(long)]
    guild_id: String,
    /// Expected owner user ID of that guild.
    #[arg(long)]
    guild_owner_id: String,
}

#[derive(clap::Args)]
struct Access {
    #[command(flatten)]
    target: Target,
    /// Private file with the existing bot token only, without the Bot prefix.
    #[arg(long)]
    bot_token_file: PathBuf,
    /// Exact review_sha256 from the offline preview.
    #[arg(long)]
    confirm: String,
}

use openemployee_store::discord::snowflake;

impl Target {
    fn review(&self) -> Result<(Value, String)> {
        let owner = match (&self.team_id, &self.owner_id) {
            (Some(id), None) | (None, Some(id)) => id,
            _ => anyhow::bail!("choose one Discord team or individual application owner"),
        };
        let ids = [
            &self.application_id,
            &self.bot_id,
            &self.guild_id,
            &self.guild_owner_id,
            owner,
        ];
        ensure!(
            ids.iter().all(|id| snowflake(id)),
            "use canonical Discord IDs of 15-20 decimal digits"
        );
        ensure!(
            self.guild_id != self.application_id
                && self.guild_id != self.bot_id
                && self.guild_id != self.guild_owner_id
                && self.guild_id != *owner
                && self.bot_id != self.guild_owner_id
                && self.bot_id != *owner,
            "the server, bot and owner accounts must be distinct"
        );
        let mut plan = json!({
            "operation":"discord.private_guild_bot.v1", "target":self,
            "authorization_endpoint":AUTHORIZE,
            "install_url_sha256":hex::encode(Sha256::digest(self.install_url().as_bytes())),
            "scope":"bot", "included_scope":"applications.commands", "permissions":"0",
            "integration_type":0, "disable_guild_select":true,
            "limits":"Server roles and channel overrides can grant access even when the link requests zero permissions. Inspect the server before approving."
        });
        plan.sort_all_objects();
        let digest = hex::encode(Sha256::digest(serde_json::to_vec(&plan)?));
        Ok((plan, digest))
    }

    fn install_url(&self) -> String {
        // Both interpolated values are canonical decimal snowflakes from review().
        format!(
            "{AUTHORIZE}?client_id={}&scope=bot&permissions=0&integration_type=0&guild_id={}&disable_guild_select=true",
            self.application_id, self.guild_id
        )
    }
}

async fn execute(
    command: Command,
    #[cfg(test)] fixture: Option<std::net::SocketAddr>,
) -> Result<Value> {
    let verify = matches!(command, Command::Verify(_));
    let access = match command {
        Command::Preview(target) => {
            let (plan, digest) = target.review()?;
            return Ok(json!({"status":"review_required","plan":plan,"review_sha256":digest}));
        }
        Command::InstallUrl(access) | Command::Verify(access) => access,
    };
    let target = &access.target;
    let (plan, digest) = target.review()?;
    ensure!(
        access.confirm == digest,
        "Discord target or review changed; preview again"
    );
    let api = api::Api::new(
        &access.bot_token_file,
        #[cfg(test)]
        fixture,
    )?;
    checks::application(&api, target).await?;
    if !verify {
        return Ok(json!({"status":"operator_install_required", "plan":plan,
                         "review_sha256":digest,"install_url":target.install_url()}));
    }
    let channels = checks::membership(&api, target).await?;
    Ok(
        json!({"status":"guild_membership_checked", "plan":plan, "review_sha256":digest,
              "checked_at":chrono::Utc::now(), "channels_checked":channels,
              "base_permissions":"0","commands_observed":0}),
    )
}

pub(super) async fn run(args: Args) -> Result<()> {
    let result = execute(
        args.command,
        #[cfg(test)]
        None,
    )
    .await?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
