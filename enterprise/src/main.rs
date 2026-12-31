use anyhow::Context;
use clap::{Parser, Subcommand};
use openemployee_store::{Keyring, Store};
use std::{io::Read, path::PathBuf};

mod api;
mod branding;
mod collaboration;
mod controls;
mod delivery;
mod entitlement;
mod licenses;
mod oidc;
mod rollouts;
mod saml;
mod scim;
mod signin;

// This is a trusted adapter boundary, not an HTTP credential endpoint.
pub use api::workload_bindings::broker as workload;

#[derive(Parser)]
#[command(name = "openemployee license")]
struct LicenseCli {
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    database_url: Option<String>,
    #[command(subcommand)]
    command: LicenseCommand,
}

#[derive(Subcommand)]
enum LicenseCommand {
    /// Identify the embedded public verifier without opening the company database.
    Verifier,
    /// Display organization ID, local production seat coverage, entitlement, and renewal.
    Status,
    /// Verify and install a signed offline entitlement.
    Import { file: PathBuf },
}

#[derive(Parser)]
#[command(name = "openemployee audit")]
struct AuditCli {
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    database_url: String,
    #[arg(long, env = "OPENEMPLOYEE_CREDENTIAL_KEY_FILE")]
    credential_key_file: Option<PathBuf>,
    #[command(subcommand)]
    command: AuditCommand,
}

#[derive(Subcommand)]
enum AuditCommand {
    /// Create a destination and backfill retained records starting at the requested sequence.
    Configure {
        #[arg(long)]
        endpoint: String,
        #[arg(long, value_enum)]
        format: delivery::Format,
        #[arg(long, default_value_t = 1)]
        first_seq: i64,
        #[arg(long)]
        token_file: PathBuf,
    },
    /// Show the highest acceptance, complete prefix, delivery gaps and backlog.
    Health { destination: uuid::Uuid },
    /// Replace a receiver token while retaining its delivery IDs and backlog.
    Rotate {
        destination: uuid::Uuid,
        #[arg(long)]
        expected_revision: i64,
        #[arg(long)]
        token_file: PathBuf,
    },
    /// Deliver audit records to the configured destination.
    Deliver {
        destination: uuid::Uuid,
        #[arg(long)]
        once: bool,
    },
    /// Stop future delivery to a destination.
    Disable { destination: uuid::Uuid },
}

fn receiver_token(path: PathBuf) -> anyhow::Result<String> {
    let mut token = String::new();
    std::fs::File::open(path)?
        .take(16_387)
        .read_to_string(&mut token)?;
    anyhow::ensure!(token.len() <= 16_386, "receiver token file too large");
    Ok(token)
}

async fn audit(args: AuditCli) -> anyhow::Result<()> {
    let core = Store::open(&args.database_url).await?;
    let pool = core.postgres();
    let licenses =
        licenses::Licenses::open(pool.clone(), entitlement::Verifier::distribution()?).await?;
    let delivery = delivery::Delivery::open(pool.clone(), licenses).await?;
    let key = || {
        Keyring::load(
            args.credential_key_file
                .as_deref()
                .context("configure the operator credential key")?,
        )
        .map_err(anyhow::Error::from)
    };
    match args.command {
        AuditCommand::Configure {
            endpoint,
            format,
            first_seq,
            token_file,
        } => {
            let token = receiver_token(token_file)?;
            println!(
                "{}",
                delivery
                    .configure(&endpoint, format, first_seq, token.trim(), &key()?)
                    .await?
            );
        }
        AuditCommand::Health { destination } => println!(
            "{}",
            serde_json::to_string_pretty(&delivery.health(destination).await?)?
        ),
        AuditCommand::Rotate {
            destination,
            expected_revision,
            token_file,
        } => {
            let token = receiver_token(token_file)?;
            let revision = delivery
                .rotate(destination, expected_revision, token.trim(), &key()?)
                .await?;
            println!("Receiver credential revision {revision}");
        }
        AuditCommand::Disable { destination } => delivery.disable(destination).await?,
        AuditCommand::Deliver { destination, once } => {
            let key = key()?;
            loop {
                let sent = delivery.step(destination, &key).await?;
                if once {
                    break;
                }
                tokio::select! {
                    result = tokio::signal::ctrl_c() => { result?; break; }
                    _ = tokio::time::sleep(std::time::Duration::from_millis(if sent {10} else {500})) => (),
                }
            }
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if std::env::args_os().nth(1).is_some_and(|v| v == "saml") {
        return saml::command(saml::Cli::parse_from(std::env::args_os().skip(1))).await;
    }
    if std::env::args_os().nth(1).is_some_and(|v| v == "oidc") {
        let input = OidcCli::parse_from(std::env::args_os().skip(1));
        return oidc_command(input).await;
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|v| v == "scim-token")
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let config = ScimCli::parse_from(std::env::args_os().skip(1));
        let store = Store::open(&config.database_url).await?;
        let licenses = licenses::Licenses::open(
            store.postgres().clone(),
            entitlement::Verifier::distribution()?,
        )
        .await?;
        licenses.require().await?;
        let directory = scim::Directory::open(store.postgres().clone(), licenses).await?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&config.token_file)
            .context("create a new private SCIM token file")?;
        writeln!(file, "{}", directory.rotate().await?)?;
        file.sync_all()?;
        println!("SCIM credential written to {}", config.token_file.display());
        return Ok(());
    }
    if std::env::args_os().nth(1).is_some_and(|v| v == "audit") {
        return audit(AuditCli::parse_from(std::env::args_os().skip(1))).await;
    }
    if std::env::args_os().nth(1).is_some_and(|v| v == "license") {
        let args = LicenseCli::parse_from(std::env::args_os().skip(1));
        let verifier = entitlement::Verifier::distribution()?;
        if matches!(args.command, LicenseCommand::Verifier) {
            println!("{}", serde_json::to_string_pretty(&verifier.identity()?)?);
            return Ok(());
        }
        let url = args
            .database_url
            .as_deref()
            .context("set DATABASE_URL or --database-url")?;
        let core = Store::open(url).await?;
        let licenses = licenses::Licenses::open(core.postgres().clone(), verifier).await?;
        let output = match args.command {
            LicenseCommand::Verifier => unreachable!("handled before database access"),
            LicenseCommand::Status => licenses.status().await?,
            LicenseCommand::Import { file } => {
                let mut key = String::new();
                std::fs::File::open(file)
                    .context("open signed entitlement file")?
                    .take((entitlement::MAX_KEY_SIZE + 1) as u64)
                    .read_to_string(&mut key)?;
                licenses.import(&key).await?
            }
        };
        println!("{}", serde_json::to_string_pretty(&output)?);
        return Ok(());
    }
    openemployee::run_with_dispatch_and_alerts(
        api::routes,
        Some(std::sync::Arc::new(
            api::workload_bindings::dispatch::Reader::default(),
        )),
        Some(|store, device| Box::pin(licenses::managed_alert_allowed(store, device))),
    )
    .await
}

#[derive(Parser)]
#[command(name = "openemployee scim-token")]
struct ScimCli {
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    database_url: String,
    #[arg(long)]
    token_file: PathBuf,
}

#[derive(Parser)]
#[command(name = "openemployee oidc")]
struct OidcCli {
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    database_url: String,
    #[arg(long, env = "OPENEMPLOYEE_CREDENTIAL_KEY_FILE")]
    credential_key_file: Option<PathBuf>,
    #[arg(long)]
    recovery_token_file: PathBuf,
    #[command(subcommand)]
    action: OidcCommand,
}

#[derive(Subcommand)]
enum OidcCommand {
    /// Configure a trusted OpenID Provider after checking the local recovery account.
    Configure {
        settings: PathBuf,
        #[arg(long)]
        client_secret_file: Option<PathBuf>,
    },
    /// Bind an exact provider subject to an existing employee.
    Bind {
        subject: String,
        employee: uuid::Uuid,
    },
}

async fn oidc_command(input: OidcCli) -> anyhow::Result<()> {
    let core = Store::open(&input.database_url).await?;
    let mut recovery = String::new();
    std::fs::File::open(input.recovery_token_file)?
        .take(1025)
        .read_to_string(&mut recovery)?;
    anyhow::ensure!(recovery.len() <= 1024, "invalid recovery token file");
    let actor = core.authenticate(recovery.trim()).await?;
    let licenses = licenses::Licenses::open(
        core.postgres().clone(),
        entitlement::Verifier::distribution()?,
    )
    .await?;
    let key = input
        .credential_key_file
        .as_deref()
        .map(Keyring::load)
        .transpose()?
        .map(std::sync::Arc::new);
    let identity = oidc::Identity::open(core, licenses, key).await?;
    match input.action {
        OidcCommand::Configure {
            settings,
            client_secret_file,
        } => {
            let source = std::fs::File::open(settings)?.take(32_768);
            let settings = serde_json::from_reader(source)?;
            let secret = client_secret_file
                .map(|path| -> std::io::Result<String> {
                    let mut value = String::new();
                    std::fs::File::open(path)?
                        .take(16_385)
                        .read_to_string(&mut value)?;
                    Ok(value)
                })
                .transpose()?;
            identity
                .configure(&actor, settings, secret.as_deref().map(str::trim))
                .await?;
        }
        OidcCommand::Bind { subject, employee } => {
            identity.bind(&actor, &subject, employee).await?
        }
    }
    println!("OIDC configuration saved.");
    Ok(())
}
