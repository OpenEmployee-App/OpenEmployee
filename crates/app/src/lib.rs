use anyhow::Context;
use clap::{Parser, Subcommand};
use openemployee_domain::{RolePack, swarm::SwarmPlan};
use openemployee_store::Store;
use std::{net::SocketAddr, path::PathBuf, time::Duration};

mod activity;
mod api;
mod artifact_links;
mod artifacts;
mod assistant;
mod backup;
mod cards;
mod chat_delivery;
mod chat_setup;
mod cycle;
mod demo;
mod documents;
mod execute;
mod gateway;
mod google_chat;
mod hooks;
mod inference;
mod knowledge;
mod line_works;
mod local_admin;
mod mattermost;
mod mcp;
mod meetings;
mod mobile_alerts;
mod modules;
mod onboarding;
mod peer_delegation;
mod previews;
mod probes;
mod pull_watch;
mod qualification;
mod release_gate;
mod replay;
mod review;
mod rounds;
mod slack;
mod swarm_cli;
mod teams;
mod teams_delivery;
mod tracker_notifications;
mod ui;
mod unique_json;
mod vision;
mod webex;
mod workspace;

pub use artifacts::DocumentReader;
pub use execute::{ChannelRead, ChannelReader, Runtime};
pub use ui::ReviewProofScript;

/// The production Core API without a credential key or file backend.
#[cfg(feature = "api-fixtures")]
pub fn fixture_api(store: Store) -> axum::Router {
    api::router(store, None, artifacts::Artifacts(None))
}

#[derive(Parser)]
#[command(name = "openemployee", version)]
struct Args {
    #[command(subcommand)]
    command: Command,
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    database_url: Option<String>,
    #[arg(long, env = "OPENEMPLOYEE_CREDENTIAL_KEY_FILE")]
    credential_key_file: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Command {
    /// Deliver redacted decision alerts to subscribed, active operator devices.
    MobileAlerts(mobile_alerts::Args),
    /// Inspect a pending action, or approve its exact reviewed digest.
    Review(review::Args),
    /// Prepare a workplace chat app and review its installation requirements.
    ChatSetup(chat_setup::Args),
    #[command(hide = true)]
    SourceReader,
    /// Serve PDF extraction in the isolated, networkless reader container.
    PdfWorker {
        /// Require a live protocol response from an existing reader.
        #[arg(long)]
        check: bool,
    },
    /// Generate the operator-held key for encrypted provider credentials.
    GenerateCredentialKey { path: PathBuf },
    /// Snapshot Postgres, artifact revisions, and configured credential key.
    Backup {
        directory: PathBuf,
        #[arg(long, env = "OPENEMPLOYEE_ARTIFACT_ROOT")]
        artifact_root: Option<PathBuf>,
    },
    /// Restore a private backup into a fresh database with all seats paused.
    Restore {
        directory: PathBuf,
        #[arg(long, env = "OPENEMPLOYEE_ARTIFACT_ROOT")]
        artifact_root: Option<PathBuf>,
    },
    /// Prepare a replacement code for an enrolled administrator, or a local session otherwise.
    RecoverySession {
        #[arg(long)]
        administrator: uuid::Uuid,
        #[arg(long)]
        token_file: PathBuf,
    },
    /// Prepare a one-use local passkey invitation after independently verifying the employee.
    PasskeyInvitation {
        #[arg(long)]
        administrator: uuid::Uuid,
        #[arg(long)]
        employee: uuid::Uuid,
        #[arg(long, env = "OPENEMPLOYEE_PASSKEY_ORIGIN")]
        origin: String,
        #[arg(long)]
        token_file: PathBuf,
    },
    /// Check the selected database and schema.
    Doctor,
    /// Report which external evidence is still required before production release.
    ReleaseGate(release_gate::Args),
    /// Print the embedded Core database migration versions and checksums without connecting.
    MigrationInventory,
    /// Validate a portable role manifest without credentials.
    ValidateRole { path: PathBuf },
    /// Validate a bounded swarm plan and print its stable digest without credentials.
    ValidateSwarm { path: PathBuf },
    /// Inspect and control a bounded swarm in the local installation.
    Swarm {
        #[command(subcommand)]
        action: swarm_cli::Action,
        #[arg(long)]
        token_file: PathBuf,
    },
    /// Import a validated portable manifest with an authorized local session.
    RoleImport {
        path: PathBuf,
        #[arg(long)]
        token_file: PathBuf,
    },
    /// Export an exact published role version without seat data or credentials.
    RoleExport {
        role: String,
        digest: String,
        #[arg(long)]
        token_file: PathBuf,
    },
    /// Run the three sealed reference tasks in a dedicated fixture database.
    Demo {
        #[arg(long)]
        cycle: bool,
    },
    /// Start the API. Release installations check in once per UTC day.
    Serve {
        /// Start with workforce counts off. The installation check-in continues.
        #[arg(long, env = "OPENEMPLOYEE_REQUIRE_ACTIVITY_CONSENT")]
        require_activity_consent: bool,
        #[arg(long, default_value = "127.0.0.1:8080")]
        listen: SocketAddr,
        /// Send fixed calculation reason codes to a private Unix datagram socket
        /// during local qualification. Linux only; requires a loopback port of 0.
        #[arg(long)]
        calculation_observer: Option<PathBuf>,
        /// Maximum PostgreSQL connections for this API instance.
        #[arg(long, env = "OPENEMPLOYEE_API_DATABASE_CONNECTIONS",
              default_value_t = Store::DEFAULT_CONNECTIONS,
              value_parser = clap::value_parser!(u32).range(16..=64))]
        database_connections: u32,
        /// Limit concurrent direct employee searches per API replica.
        #[arg(long, env = "OPENEMPLOYEE_SEARCH_CONCURRENCY",
              value_parser = clap::value_parser!(u32).range(1..=64))]
        search_concurrency: Option<u32>,
        /// Limit hybrid searches only, leaving direct lookups outside this queue.
        #[arg(long, env = "OPENEMPLOYEE_HYBRID_SEARCH_CONCURRENCY",
              conflicts_with = "search_concurrency",
              value_parser = clap::value_parser!(u32).range(1..=64))]
        hybrid_search_concurrency: Option<u32>,
        #[arg(long, env = "OPENEMPLOYEE_ARTIFACT_ROOT")]
        artifact_root: Option<PathBuf>,
    },
    /// Mint a short-lived local administrator token in the fixture database.
    FixtureSession {
        #[arg(long)]
        token_file: PathBuf,
    },
    /// Initialize a company. Only the running API can send installation reports.
    Bootstrap {
        #[arg(long)]
        company: String,
        #[arg(long)]
        administrator: String,
        #[arg(long)]
        token_file: PathBuf,
    },
    /// Run the deterministic executor in the fixture installation.
    FixtureExecutor {
        #[arg(long)]
        once: bool,
    },
    /// Run live work using configured model and provider bindings.
    Executor {
        #[arg(long, env = "OPENEMPLOYEE_ARTIFACT_ROOT")]
        artifact_root: Option<PathBuf>,
        /// Maximum wait for one read-only research brief reply, within its existing task lease.
        #[arg(long, env = "OPENEMPLOYEE_RESEARCH_TIMEOUT_SECONDS", default_value_t = 55,
              value_parser = clap::value_parser!(u64).range(1..=70))]
        research_timeout_seconds: u64,
        #[arg(long)]
        once: bool,
        #[arg(long, default_value_t = 4, value_parser = clap::value_parser!(u16).range(1..=64))]
        parallelism: u16,
    },
    /// Read current assignments for configured authoritative tracker links.
    TrackerPoller {
        #[arg(long)]
        once: bool,
    },
    /// Read one page at a time from administrator-enabled mailboxes.
    MailPoller {
        #[arg(long)]
        once: bool,
    },
    /// Poll linked private Mattermost requests using the bot's own identity.
    MattermostPoller {
        #[arg(long)]
        once: bool,
    },
    /// Index one leased page at a time from explicitly selected knowledge sources.
    KnowledgePoller {
        #[arg(long)]
        once: bool,
    },
    /// Deliver signed, opt-in worker status notifications.
    HookDelivery {
        #[arg(long)]
        once: bool,
    },
    /// Send reviewed requester results through the approved Slack connection.
    SlackDelivery {
        #[arg(long)]
        once: bool,
    },
    /// Send reviewed requester results to verified private Teams chats.
    TeamsDelivery {
        #[arg(long)]
        once: bool,
    },
    /// Consume one approved room visit on a trusted media host.
    MeetingRun {
        #[arg(long)]
        visit: uuid::Uuid,
        #[arg(long)]
        config: PathBuf,
    },
    /// Boot workspaces on demand and stop unused compute without discarding disks.
    WorkspaceController {
        #[arg(long)]
        host: String,
        #[arg(long, value_enum)]
        provider: workspace::Backend,
        #[arg(long, default_value_t = 4)]
        capacity: i32,
        #[arg(long, default_value_t = 300)]
        warm_seconds: i32,
        #[arg(long)]
        simulation_root: Option<PathBuf>,
        #[arg(long)]
        linux_image: Option<PathBuf>,
        /// Private company Windows bridge configuration (mode 0600).
        #[arg(long)]
        windows_config: Option<PathBuf>,
        #[arg(long)]
        once: bool,
    },
    /// Serve registered previews on the dedicated preview origin.
    PreviewGateway {
        #[arg(long, default_value = "127.0.0.1:8081")]
        listen: SocketAddr,
        /// Serve this registered service as a read-only progress feed. Repeat for more services.
        #[arg(long)]
        progress_service: Vec<uuid::Uuid>,
    },
}

pub async fn run() -> anyhow::Result<()> {
    run_with(|_, _| async { Ok(axum::Router::new()) }).await
}

pub async fn run_with<F, Fut>(extension: F) -> anyhow::Result<()>
where
    F: FnOnce(Store, Option<std::sync::Arc<openemployee_store::Keyring>>) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<axum::Router>>,
{
    run_with_router(
        |store, key, router| async move { Ok(router.merge(extension(store, key).await?)) },
    )
    .await
}

/// Let a distribution wrap the assembled HTTP service, including Core pages.
/// CLI commands and background workers never initialize the HTTP extension.
pub async fn run_with_router<F, Fut>(assemble: F) -> anyhow::Result<()>
where
    F: FnOnce(Store, Option<std::sync::Arc<openemployee_store::Keyring>>, axum::Router) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<axum::Router>>,
{
    run_with_dispatch(assemble, None).await
}

/// A trusted distribution can own a channel lookup without exposing any
/// managed credential to the executor or initializing the HTTP service.
pub async fn run_with_dispatch<F, Fut>(
    assemble: F,
    reader: Option<std::sync::Arc<dyn ChannelReader>>,
) -> anyhow::Result<()>
where
    F: FnOnce(Store, Option<std::sync::Arc<openemployee_store::Keyring>>, axum::Router) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<axum::Router>>,
{
    run_with_dispatch_and_alerts(assemble, reader, None).await
}

/// Apply the distribution's session check to the separate notification process.
pub async fn run_with_dispatch_and_alerts<F, Fut>(
    assemble: F,
    reader: Option<std::sync::Arc<dyn ChannelReader>>,
    alert_check: Option<openemployee_store::mobile::ManagedAlertCheck>,
) -> anyhow::Result<()>
where
    F: FnOnce(Store, Option<std::sync::Arc<openemployee_store::Keyring>>, axum::Router) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<axum::Router>>,
{
    let Args {
        command,
        database_url,
        credential_key_file,
    } = Args::parse();
    match command {
        Command::MobileAlerts(args) => {
            let key = openemployee_store::Keyring::load(
                credential_key_file
                    .as_deref()
                    .context("mobile alerts require the credential key")?,
            )?;
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            mobile_alerts::run(args, Store::open(&url).await?, key, alert_check).await?;
        }
        Command::Review(args) => review::run(args).await?,
        Command::ChatSetup(args) => {
            chat_setup::run(args, database_url, credential_key_file).await?
        }
        Command::SourceReader => {
            anyhow::ensure!(
                database_url.is_none() && credential_key_file.is_none(),
                "source reader must not have control-plane credentials"
            );
            documents::files::run_cli()?;
        }
        Command::PdfWorker { check } => {
            anyhow::ensure!(
                database_url.is_none() && credential_key_file.is_none(),
                "PDF worker must not have control-plane credentials"
            );
            if check {
                documents::pdf::health()?;
            } else {
                documents::pdf::serve()?;
            }
        }
        Command::Backup {
            directory,
            artifact_root,
        } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            backup::backup(&url, directory, artifact_root, credential_key_file).await?;
            println!("Private backup complete.");
        }
        Command::Restore {
            directory,
            artifact_root,
        } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            backup::restore(&url, directory, artifact_root, credential_key_file).await?;
            println!("Restored with seats paused. Reconcile outstanding effects before resuming.");
        }
        Command::PasskeyInvitation {
            administrator,
            employee,
            origin,
            token_file,
        } => {
            use std::{io::Write, os::unix::fs::OpenOptionsExt};
            let site = openemployee_store::passkeys::Site::new(&origin)?;
            let store =
                Store::open(&database_url.context("set DATABASE_URL or --database-url")?).await?;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&token_file)?;
            let invitation = store
                .passkey_invitation(&site, administrator, employee)
                .await?;
            writeln!(file, "{invitation}")?;
            file.sync_all()?;
            println!(
                "Passkey invitation written to {}. Deliver it privately to the verified employee within 10 minutes.",
                token_file.display()
            );
        }
        Command::RecoverySession {
            administrator,
            token_file,
        } => {
            use std::{io::Write, os::unix::fs::OpenOptionsExt};
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let store = Store::open(&url).await?;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&token_file)?;
            let token = store.recovery_session(administrator).await?;
            writeln!(file, "{token}")?;
            file.sync_all()?;
            if token.starts_with("recover-") {
                println!(
                    "A single-use passkey replacement code was written to {}. On the sign-in page, choose \"Invitation or recovery code\" within 10 minutes. This is not a session token.",
                    token_file.display()
                );
            } else {
                println!("Recovery session written to {}", token_file.display());
            }
        }
        Command::GenerateCredentialKey { path } => {
            use std::{io::Write, os::unix::fs::OpenOptionsExt};
            let mut file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&path)
                .context("create a new private key file")?;
            file.write_all(openemployee_store::Keyring::generate().as_ref())?;
            file.sync_all()?;
            println!("Credential key written to {}", path.display());
        }
        Command::Doctor => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            Store::open(&url).await?.ready().await?;
            println!("OpenEmployee database is ready.");
        }
        Command::ReleaseGate(args) => release_gate::run(args)?,
        Command::MigrationInventory => {
            let inventory = openemployee_store::MIGRATOR
                .iter()
                .map(|migration| {
                    serde_json::json!({
                        "version": migration.version,
                        "sha384": hex::encode(&migration.checksum)
                    })
                })
                .collect::<Vec<_>>();
            println!("{}", serde_json::to_string(&inventory)?);
        }
        Command::ValidateRole { path } => {
            let pack: RolePack = serde_json::from_slice(&std::fs::read(path)?)?;
            pack.validate()?;
            println!("{} {}", pack.role, pack.digest());
        }
        Command::ValidateSwarm { path } => {
            let plan: SwarmPlan = serde_json::from_slice(&std::fs::read(path)?)?;
            plan.validate()?;
            println!("{}", plan.digest());
        }
        Command::Swarm { action, token_file } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            swarm_cli::run(&url, action, &token_file, credential_key_file.as_deref()).await?;
        }
        Command::RoleImport { path, token_file } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let pack: RolePack = serde_json::from_slice(&std::fs::read(path)?)?;
            let store = Store::open(&url).await?;
            let actor = local_session(&store, &token_file).await?;
            println!("{}", store.publish_role(&actor, pack).await?);
        }
        Command::RoleExport {
            role,
            digest,
            token_file,
        } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let store = Store::open(&url).await?;
            let actor = local_session(&store, &token_file).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&store.export_role(&actor, &role, &digest).await?)?
            );
        }
        Command::Demo { cycle } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let store = Store::open(&url).await?;
            println!(
                "{}",
                if cycle {
                    serde_json::to_string_pretty(&cycle::run(&store).await?)?
                } else {
                    serde_json::to_string_pretty(&demo::run(&store).await?)?
                }
            );
        }
        Command::Serve {
            require_activity_consent,
            listen,
            calculation_observer,
            database_connections,
            search_concurrency,
            hybrid_search_concurrency,
            artifact_root,
        } => {
            let observer = calculation_observer
                .as_deref()
                .map(|path| knowledge::CalculationObserver::connect(path, listen))
                .transpose()?;
            let search_limit = search_concurrency.or(hybrid_search_concurrency);
            if search_limit.is_some_and(|n| n > database_connections) {
                anyhow::bail!("search concurrency cannot exceed the API connection limit");
            }
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let store = Store::open_with_connections(&url, database_connections).await?;
            if require_activity_consent {
                store.require_activity_consent().await?;
            }
            let key = credential_key_file
                .as_deref()
                .map(openemployee_store::Keyring::load)
                .transpose()?
                .map(std::sync::Arc::new);
            let artifacts = artifact_root
                .as_deref()
                .map(artifacts::BlobStore::open)
                .transpose()?
                .map(std::sync::Arc::new);
            let router = api::router(
                store.clone(),
                key.clone(),
                artifacts::Artifacts(artifacts.clone()),
            );
            let router = match observer {
                Some(observer) => router.layer(axum::Extension(observer)),
                None => router,
            };
            let router = match search_limit {
                Some(limit) => router.layer(axum::Extension(knowledge::SearchGate::new(
                    limit,
                    hybrid_search_concurrency.is_some(),
                ))),
                None => router,
            };
            let app = assemble(store.clone(), key.clone(), router).await?;
            let app = match artifacts {
                Some(files) => app.layer(axum::Extension(DocumentReader(files))),
                None => app,
            };
            let app = api::passkeys::install(app, store.clone())?;
            // Launchers may remove the temporary key as soon as they read this line.
            let listener = tokio::net::TcpListener::bind(listen).await?;
            println!("OpenEmployee API listening on {}", listener.local_addr()?);
            let verifier = key.map(|key| tokio::spawn(line_works::run(store.clone(), key)));
            let reporter = tokio::spawn(activity::report(store));
            let result = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await;
            reporter.abort();
            if let Some(verifier) = verifier {
                verifier.abort();
            }
            result?;
        }
        Command::FixtureSession { token_file } => {
            use std::{io::Write, os::unix::fs::OpenOptionsExt};
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let store = Store::open(&url).await?;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&token_file)
                .context("create a new private token file")?;
            let fixture = store.seed_fixture().await?;
            writeln!(file, "{}", fixture.admin_token)?;
            println!("Fixture session written to {}", token_file.display());
        }
        Command::Bootstrap {
            company,
            administrator,
            token_file,
        } => {
            use std::{io::Write, os::unix::fs::OpenOptionsExt};
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let store = Store::open(&url).await?;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&token_file)
                .context("create a new private token file")?;
            let token = store.bootstrap(&company, &administrator).await?;
            writeln!(file, "{token}")?;
            println!("Initial local session written to {}", token_file.display());
            if activity::DISTRIBUTION {
                eprintln!(
                    "The API sends a required daily installation check-in to {}. \
                     To start without optional workforce counts, use --require-activity-consent on every API. \
                     Task totals default off. See Administration > Installation activity.",
                    activity::ENDPOINT
                );
            }
        }
        Command::FixtureExecutor { once } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let store = Store::open(&url).await?;
            store.require_fixture().await?;
            loop {
                let result = demo::poll(&store).await;
                if once {
                    println!("{}", serde_json::to_string(&result?)?);
                    break;
                }
                match result {
                    Ok(openemployee_store::Step::Idle) => {}
                    Ok(step) => println!("{}", serde_json::to_string(&step)?),
                    Err(_) => eprintln!("Fixture work could not be completed; inspect task state."),
                }
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => break,
                    _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                }
            }
        }
        Command::HookDelivery { once } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let key = openemployee_store::Keyring::load(
                credential_key_file
                    .as_deref()
                    .context("event hooks require the credential key")?,
            )?;
            let store = Store::open(&url).await?;
            let worker = hooks::Delivery::new()?;
            let shutdown = tokio::signal::ctrl_c();
            tokio::pin!(shutdown);
            loop {
                let result = worker.step(&store, &key).await;
                if once {
                    result?;
                    break;
                }
                let delay = match result {
                    Ok(true) => 20,
                    Ok(false) => 500,
                    Err(_) => {
                        eprintln!(
                            "Hook delivery unavailable; check configuration and delivery status."
                        );
                        5000
                    }
                };
                tokio::select! {
                    result=&mut shutdown=>{result?;break;}
                    _=tokio::time::sleep(Duration::from_millis(delay))=>(),
                }
            }
        }
        Command::SlackDelivery { once } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let store = Store::open(&url).await?;
            let key = credential_key_file
                .as_deref()
                .map(openemployee_store::Keyring::load)
                .transpose()?;
            let runtime = slack::Delivery::new(Duration::from_secs(12))?;
            let shutdown = tokio::signal::ctrl_c();
            tokio::pin!(shutdown);
            loop {
                let worked = runtime.step(&store, key.as_ref()).await?;
                if once {
                    break;
                }
                tokio::select! {
                    result=&mut shutdown=>{result?;break;}
                    _=tokio::time::sleep(Duration::from_millis(if worked {20}else{300}))=>(),
                }
            }
        }
        Command::TeamsDelivery { once } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let store = Store::open(&url).await?;
            let key = credential_key_file
                .as_deref()
                .map(openemployee_store::Keyring::load)
                .transpose()?;
            let runtime = teams_delivery::Delivery::new(Duration::from_secs(12))?;
            let shutdown = tokio::signal::ctrl_c();
            tokio::pin!(shutdown);
            loop {
                let worked = runtime.step(&store, key.as_ref()).await?;
                if once {
                    break;
                }
                tokio::select! {
                    result=&mut shutdown=>{result?;break;}
                    _=tokio::time::sleep(Duration::from_millis(if worked {20}else{300}))=>(),
                }
            }
        }
        Command::KnowledgePoller { once } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let key = openemployee_store::Keyring::load(
                credential_key_file
                    .as_deref()
                    .context("knowledge synchronization requires the credential key")?,
            )?;
            let store = Store::open(&url).await?;
            let shutdown = tokio::signal::ctrl_c();
            tokio::pin!(shutdown);
            loop {
                let worked = tokio::select! {
                    result=&mut shutdown=>{result?;break;}
                    result=knowledge::poll(&store,&key)=>result?,
                };
                if once {
                    break;
                }
                if !worked {
                    tokio::select! {
                        result=&mut shutdown=>{result?;break;}
                        _=tokio::time::sleep(Duration::from_secs(2))=>(),
                    }
                }
            }
        }
        Command::MattermostPoller { once } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let key = openemployee_store::Keyring::load(
                credential_key_file
                    .as_deref()
                    .context("Mattermost intake requires the provider credential key")?,
            )?;
            mattermost::run(&Store::open(&url).await?, &key, once).await?;
        }
        Command::MailPoller { once } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let key = openemployee_store::Keyring::load(
                credential_key_file
                    .as_deref()
                    .context("mail intake requires the provider credential key")?,
            )?;
            let store = Store::open(&url).await?;
            let runtime = execute::Runtime::new(Duration::from_secs(10))?;
            let shutdown = tokio::signal::ctrl_c();
            tokio::pin!(shutdown);
            loop {
                let worked = tokio::select! {
                    result=&mut shutdown=>{result?;break;}
                    result=runtime.poll_mail(&store,&key)=>result?,
                };
                if once {
                    break;
                }
                if !worked {
                    tokio::select! {
                        result=&mut shutdown=>{result?;break;}
                        _=tokio::time::sleep(Duration::from_secs(1))=>(),
                    }
                }
            }
        }
        Command::TrackerPoller { once } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let store = Store::open(&url).await?;
            let key = credential_key_file
                .as_deref()
                .map(openemployee_store::Keyring::load)
                .transpose()?
                .map(std::sync::Arc::new);
            let runtime = execute::Runtime::new(Duration::from_secs(15))?;
            let shutdown = tokio::signal::ctrl_c();
            tokio::pin!(shutdown);
            loop {
                tokio::select! {
                    result=&mut shutdown=>{result?;break;}
                    result=runtime.poll_trackers(&store,key.clone())=>result?,
                }
                if once {
                    break;
                }
                tokio::select! {
                    result=&mut shutdown=>{result?;break;}
                    _=tokio::time::sleep(Duration::from_secs(1))=>(),
                }
            }
        }
        Command::PreviewGateway {
            listen,
            progress_service,
        } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let store = Store::open(&url).await?;
            let listener = tokio::net::TcpListener::bind(listen).await?;
            println!(
                "OpenEmployee preview gateway listening on {}",
                listener.local_addr()?
            );
            axum::serve(listener, previews::router(store, progress_service)?)
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await?;
        }
        Command::MeetingRun { visit, config } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let store = Store::open(&url).await?;
            let key = credential_key_file
                .as_deref()
                .map(openemployee_store::Keyring::load)
                .transpose()?;
            meetings::run(&store, visit, config, key.as_ref()).await?;
        }
        Command::WorkspaceController {
            host,
            provider,
            capacity,
            warm_seconds,
            simulation_root,
            linux_image,
            windows_config,
            once,
        } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let store = Store::open(&url).await?;
            let driver = workspace::Driver::new(
                &host,
                provider,
                simulation_root,
                linux_image,
                windows_config,
            )?;
            workspace::run(
                &store,
                &host,
                provider,
                capacity,
                warm_seconds,
                driver,
                once,
            )
            .await?;
        }
        Command::Executor {
            once,
            parallelism,
            artifact_root,
            research_timeout_seconds,
        } => {
            let url = database_url.context("set DATABASE_URL or --database-url")?;
            let store = Store::open(&url).await?;
            let key = credential_key_file
                .as_deref()
                .map(openemployee_store::Keyring::load)
                .transpose()?
                .map(std::sync::Arc::new);
            let mut runtime = execute::Runtime::new(Duration::from_secs(20))?
                .with_research_timeout(Duration::from_secs(research_timeout_seconds))?;
            if let Some(reader) = reader {
                runtime = runtime.with_channel_reader(reader);
            }
            if let Some(root) = artifact_root {
                runtime = runtime.with_files(artifacts::BlobStore::open(&root)?);
            }
            if once {
                println!(
                    "{}",
                    serde_json::to_string(&runtime.step(&store, key.as_deref()).await?)?
                );
            } else {
                let (stop, signal) = tokio::sync::watch::channel(false);
                let mut workers = tokio::task::JoinSet::new();
                for _ in 0..parallelism {
                    let (store, key, runtime, mut signal) =
                        (store.clone(), key.clone(), runtime.clone(), signal.clone());
                    workers.spawn(async move {
                        while !*signal.borrow() {
                            let delay = match runtime.step(&store, key.as_deref()).await {
                                Ok(openemployee_store::Step::Idle) => Duration::from_millis(300),
                                Ok(step) => {
                                    if let Ok(line) = serde_json::to_string(&step) { println!("{line}"); }
                                    Duration::ZERO
                                }
                                Err(_) => {
                                    eprintln!("Execution paused or storage unavailable; inspect task state.");
                                    Duration::from_secs(1)
                                }
                            };
                            tokio::select! {
                                _ = signal.changed() => (),
                                _ = tokio::time::sleep(delay) => (),
                            }
                        }
                    });
                }
                tokio::select! {
                    result = tokio::signal::ctrl_c() => result?,
                    worker = workers.join_next() => {
                        if let Some(worker) = worker { worker?; }
                    }
                }
                let _ = stop.send(true);
                while let Some(worker) = workers.join_next().await {
                    worker?;
                }
            }
        }
    }
    Ok(())
}

async fn local_session(
    store: &Store,
    path: &std::path::Path,
) -> anyhow::Result<openemployee_store::Human> {
    use std::io::Read;
    let mut input = String::new();
    std::fs::File::open(path)?
        .take(1025)
        .read_to_string(&mut input)?;
    anyhow::ensure!(input.len() <= 1024, "invalid session token file");
    Ok(store.authenticate(input.trim()).await?)
}

fn private_file(path: &std::path::Path) -> anyhow::Result<zeroize::Zeroizing<String>> {
    use std::{io::Read, os::unix::fs::MetadataExt};
    let file = std::fs::File::open(path).context("open private token file")?;
    let meta = file.metadata()?;
    anyhow::ensure!(
        meta.is_file() && meta.mode() & 0o077 == 0 && meta.len() <= 4096,
        "use a private regular token file (mode 0600)"
    );
    let mut input = zeroize::Zeroizing::new(String::new());
    file.take(4097).read_to_string(&mut input)?;
    let len = input.trim_end_matches(['\n', '\r']).len();
    input.truncate(len);
    anyhow::ensure!(
        !input.is_empty() && input.len() <= 4096,
        "invalid token file"
    );
    Ok(input)
}
