//! Operator-only application provisioning. Never exposed as a worker tool.
use anyhow::{Context, ensure};
use openemployee_store::{Keyring, Store, slack_setup::Plan};
use std::{io::Read, path::PathBuf};
use uuid::Uuid;

use crate::private_file;

mod api;
mod cliq;
mod discord;
mod google;
mod line_works;
mod matrix;
mod mattermost;
mod reconcile;
mod rocket_chat;
mod slack;
mod teams;
mod webex;
mod zoom;
pub(crate) use api::routes;

#[derive(clap::Args)]
pub(crate) struct Args {
    #[command(subcommand)]
    provider: Provider,
}

#[derive(clap::Subcommand)]
enum Provider {
    /// Prepare and register an unshared Zoho Cliq bot with no handlers.
    #[command(name = "zoho-cliq")]
    Cliq(cliq::Args),
    /// Review and verify an existing Discord bot for one server.
    Discord(discord::Args),
    /// Stage a disabled Google Chat configuration for your existing Workspace add-on.
    Google(google::Args),
    /// Review LINE WORKS bot registration and separate, restricted domain access.
    LineWorks(line_works::Args),
    /// Prepare a local Matrix application service registration for manual activation.
    Matrix(matrix::Args),
    /// Review and register a bot on an approved Mattermost server.
    Mattermost(mattermost::Args),
    /// Inspect an existing inactive Rocket.Chat bot account.
    RocketChat(rocket_chat::Args),
    /// Preview or register a Slack app, then authorize it from Administration.
    Slack {
        #[command(subcommand)]
        command: SlackCommand,
    },
    /// Prepare a Microsoft Teams bot app.
    Teams(teams::Args),
    /// Prepare a Zoom Team Chat app for a customer-operated HTTPS handler.
    Zoom(zoom::Args),
}

#[derive(clap::Subcommand)]
enum SlackCommand {
    /// Compare an unconfirmed registration to Slack and recover only after review.
    Reconcile(reconcile::Args),
    /// Print the exact local plan, manifest and digest without contacting Slack.
    Preview {
        #[arg(long)]
        workspace: String,
        #[arg(long)]
        origin: String,
        #[arg(long, default_value = "OpenEmployee")]
        name: String,
        #[arg(long)]
        team_id: Option<Uuid>,
        #[arg(long)]
        organization_token: bool,
        #[arg(long)]
        deliver_results: bool,
    },
    /// Validate and create exactly one reviewed manifest with Slack.
    Create {
        #[arg(long)]
        preview: PathBuf,
        #[arg(long)]
        confirm: String,
        #[arg(long)]
        token_file: PathBuf,
        #[arg(long)]
        configuration_token_file: PathBuf,
    },
}

pub(crate) async fn run(
    args: Args,
    database_url: Option<String>,
    key: Option<PathBuf>,
) -> anyhow::Result<()> {
    match args.provider {
        Provider::Cliq(args) => cliq::run(args).await,
        Provider::Discord(args) => discord::run(args).await,
        Provider::Google(args) => google::run(args).await,
        Provider::LineWorks(args) => line_works::run(args).await,
        Provider::Matrix(args) => matrix::run(args).await,
        Provider::Mattermost(args) => mattermost::run(args).await,
        Provider::RocketChat(args) => rocket_chat::run(args).await,
        Provider::Teams(args) => teams::run(args).await,
        Provider::Zoom(args) => zoom::run(args).await,
        Provider::Slack { command } => {
            match command {
                SlackCommand::Reconcile(request) => {
                    reconcile::run(request, database_url, key).await?;
                }
                SlackCommand::Preview {
                    workspace,
                    origin,
                    name,
                    team_id,
                    organization_token,
                    deliver_results,
                } => {
                    let plan = Plan {
                        id: Uuid::new_v4(),
                        workspace,
                        origin,
                        name,
                        team_id,
                        organization_token,
                        deliver_results,
                    };
                    println!("{}", serde_json::to_string_pretty(&plan.preview()?)?);
                }
                SlackCommand::Create {
                    preview,
                    confirm,
                    token_file,
                    configuration_token_file,
                } => {
                    let mut bytes = vec![];
                    std::fs::File::open(preview)?
                        .take(65537)
                        .read_to_end(&mut bytes)?;
                    ensure!(bytes.len() <= 65536, "invalid preview size");
                    let saved: serde_json::Value =
                        serde_json::from_slice(&bytes).context("invalid Slack preview")?;
                    let plan: Plan = serde_json::from_value(saved["plan"].clone())
                        .context("invalid Slack setup")?;
                    ensure!(
                        plan.preview()? == saved && saved["digest"] == confirm,
                        "manifest or digest changed; review a fresh preview"
                    );
                    let store =
                        Store::open(&database_url.context("set DATABASE_URL or --database-url")?)
                            .await?;
                    let actor = store.authenticate(&private_file(&token_file)?).await?;
                    let key = Keyring::load(&key.context("configure the credential key file")?)?;
                    slack::Slack::new()?
                        .create(
                            &store,
                            &actor,
                            &key,
                            &plan,
                            &confirm,
                            private_file(&configuration_token_file)?,
                        )
                        .await?;
                    println!(
                        "Slack setup {} recorded. Check Administration > Chat apps for installation.",
                        plan.id
                    );
                }
            }
            Ok(())
        }
    }
}
