//! Build a personal Teams bot app locally. No tenant access is needed to package it.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf};
use url::Url;
use uuid::Uuid;

mod azure;
pub(super) mod desk;
mod entra;
mod install;
mod package;
mod publish;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

#[derive(clap::Args)]
pub(crate) struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Review or create a single-tenant Microsoft Entra application for a personal bot.
    RegisterBot(entra::RegisterBot),
    /// Write an inspectable Teams ZIP; do not contact Microsoft.
    Package(Package),
    /// Write a scoped Azure Bot and Teams channel ARM template without deploying it.
    AzureTemplate(azure::Template),
    /// Submit a reviewed ZIP for tenant catalog review, or publish immediately as an admin.
    Publish(publish::Publish),
    /// Review or install the approved personal bot for one exact Entra member.
    InstallUser(install::InstallUser),
}

#[derive(clap::Args)]
struct Package {
    /// New ZIP path. Existing files are never replaced.
    #[arg(long)]
    output: PathBuf,
    /// Public HTTPS origin serving the OpenEmployee API, without a path.
    #[arg(long)]
    origin: String,
    /// Existing OpenEmployee Teams connection UUID.
    #[arg(long)]
    connection: Uuid,
    /// Stable manifest ID assigned to this Teams app.
    #[arg(long)]
    app_id: Uuid,
    /// Microsoft app (client) ID of the registered Azure Bot.
    #[arg(long)]
    bot_id: Uuid,
    #[arg(long, default_value = "1.0.0")]
    app_version: String,
    #[command(flatten)]
    developer: package::Developer,
}

fn public_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).context("expected a public HTTPS URL")?;
    ensure!(
        raw.trim() == raw
            && !raw.chars().any(char::is_control)
            && url.scheme() == "https"
            && url.domain().is_some_and(|host| host != "localhost")
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.as_str().len() <= 2048,
        "use an HTTPS domain without credentials, query or fragment"
    );
    Ok(url)
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn messaging_endpoint(origin: &str, connection: Uuid) -> Result<Url> {
    let mut origin = public_url(origin)?;
    ensure!(
        origin.path() == "/" && !connection.is_nil(),
        "enter the API origin without a path and a nonzero connection ID"
    );
    origin.set_path(&format!("/api/v1/ingress/teams/{connection}"));
    Ok(origin)
}

fn generate(args: Package) -> Result<Value> {
    let origin = messaging_endpoint(&args.origin, args.connection)?;
    let app = package::App {
        id: args.app_id,
        version: args.app_version,
        developer: args.developer,
        bot_id: args.bot_id,
    };
    let bytes = app.zip()?;
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&args.output)
        .context("choose a new Teams ZIP path")?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(json!({
        "app_id":app.id, "bot_id":app.bot_id, "version":app.version,
        "sha256":digest(&bytes), "messaging_endpoint":origin.as_str(),
        "next":"Review the ZIP. Set the Azure Bot messaging endpoint to messaging_endpoint and enable its Microsoft Teams channel. Installation and access grants are separate."
    }))
}

pub(crate) async fn run(args: Args) -> Result<()> {
    let report = match args.command {
        Command::RegisterBot(args) => entra::run(args).await?,
        Command::Package(args) => generate(args)?,
        Command::AzureTemplate(args) => azure::generate(args)?,
        Command::Publish(args) => publish::run(args).await?,
        Command::InstallUser(args) => install::run(args).await?,
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
