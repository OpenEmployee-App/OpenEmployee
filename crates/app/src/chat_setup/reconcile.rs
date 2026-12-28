//! Read a candidate app from Slack. This path never creates or edits an app.
use super::{private_file, slack::Slack};
use anyhow::{Context, Result, ensure};
use openemployee_domain::{canonical_json, sha256};
use openemployee_store::{
    Keyring, Store,
    slack_setup::{Created, Plan, slack_id},
};
use serde_json::{Value, json};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(clap::Args)]
pub(super) struct Args {
    /// Original setup ID on the unconfirmed Chat apps entry.
    #[arg(long)]
    connection: Uuid,
    /// Candidate Slack app ID from its Basic Information page.
    #[arg(long)]
    app_id: String,
    /// OAuth client ID from that same page. Not a secret.
    #[arg(long)]
    client_id: String,
    #[arg(long)]
    token_file: PathBuf,
    #[arg(long)]
    configuration_token_file: PathBuf,
    /// Omit for a read-only comparison. Confirm the exact digest from that review.
    #[arg(long, requires_all=["client_secret_file","signing_secret_file"])]
    confirm: Option<String>,
    #[arg(long, requires = "confirm")]
    client_secret_file: Option<PathBuf>,
    #[arg(long, requires = "confirm")]
    signing_secret_file: Option<PathBuf>,
}

fn normalized(mut manifest: Value) -> Result<Value> {
    let map = manifest.as_object_mut().context("missing Slack manifest")?;
    if let Some(meta) = map.remove("_metadata") {
        ensure!(
            meta["major_version"] == 1,
            "unsupported Slack manifest version"
        );
    }
    if let Some(settings) = manifest.get_mut("settings").and_then(Value::as_object_mut)
        && settings.get("is_hosted") == Some(&Value::Bool(false))
    {
        settings.remove("is_hosted");
    }
    if let Some(scopes) = manifest
        .pointer_mut("/oauth_config/scopes")
        .and_then(Value::as_object_mut)
    {
        if scopes
            .get("user")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        {
            scopes.remove("user");
        }
        if let Some(bot) = scopes.get_mut("bot").and_then(Value::as_array_mut) {
            bot.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        }
    }
    Ok(manifest)
}

pub(super) async fn compare(
    slack: &Slack,
    plan: &Plan,
    app_id: &str,
    client_id: &str,
    token: &str,
) -> Result<Value> {
    ensure!(
        slack_id(app_id, 'A')
            && client_id.len() <= 80
            && client_id.split_once('.').is_some_and(|(a, b)| [a, b]
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))),
        "check the Slack app and client IDs"
    );
    ensure!(
        !token.is_empty() && token.bytes().all(|c| c.is_ascii_graphic()),
        "invalid configuration token"
    );
    let expected = plan.manifest()?;
    let mut response = slack
        .manifest_request("export", token, &json!({"app_id":app_id}))
        .await
        .ok()
        .context("Slack did not confirm the export; leave the registration pending")?;
    ensure!(
        response["ok"] == true && response.get("app_id").is_none_or(|id| id == app_id),
        "Slack did not confirm the requested app; check the app ID and configuration read access"
    );
    let remote = normalized(response["manifest"].take())?;
    ensure!(
        remote == normalized(expected.clone())?,
        "the exported app differs from the reviewed manifest; check the app in Slack"
    );
    // Never return provider text or assume an export verifies the workspace
    // or supplied secrets. The normal OAuth installation must still succeed.
    let review = json!({"operation":"recover_slack_registration","plan":plan,
        "manifest":expected,"app_id":app_id,"client_id":client_id});
    Ok(json!({"digest":sha256(&canonical_json(&review)),"review":review}))
}

pub(super) async fn run(args: Args, database: Option<String>, key: Option<PathBuf>) -> Result<()> {
    let store = Store::open(&database.context("set DATABASE_URL or --database-url")?).await?;
    let actor = store.authenticate(&private_file(&args.token_file)?).await?;
    let setup = store
        .slack_setups(&actor, Some(args.connection))
        .await?
        .pop()
        .context("unknown Slack setup")?;
    let plan = setup.spec.0;
    ensure!(
        matches!(setup.state.as_str(), "creating" | "uncertain")
            && setup.digest == plan.preview()?["digest"],
        "only unconfirmed setups with their original manifest can be recovered"
    );
    let reviewed = compare(
        &Slack::new()?,
        &plan,
        &args.app_id,
        &args.client_id,
        &private_file(&args.configuration_token_file)?,
    )
    .await?;
    let Some(confirm) = args.confirm else {
        println!("{}", serde_json::to_string_pretty(&reviewed)?);
        return Ok(());
    };
    ensure!(
        reviewed["digest"] == confirm,
        "registration changed; compare and review again"
    );
    let key = Keyring::load(&key.context("configure the credential key file")?)?;
    let client = private_file(
        &args
            .client_secret_file
            .context("provide client secret file")?,
    )?;
    let signing = private_file(
        &args
            .signing_secret_file
            .context("provide signing secret file")?,
    )?;
    ensure!(
        client != signing
            && [client.as_str(), signing.as_str()]
                .iter()
                .all(|s| s.bytes().all(|c| c.is_ascii_graphic())),
        "check the Slack client and signing secrets"
    );
    store
        .reconcile_slack_creation(
            &actor,
            &plan,
            Created {
                app_id: &args.app_id,
                client_id: &args.client_id,
                client_secret: &client,
                signing_secret: &signing,
            },
            &key,
        )
        .await?;
    println!(
        "Recovered the registration for {}. Complete installation in Administration > Chat apps.",
        args.connection
    );
    Ok(())
}
