use super::{
    Access, Plan, Region,
    journal::{self, Journal},
    provider::{Api, Bot},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

const UNCERTAIN: &str = "Cliq creation unconfirmed. Keep the attempt record. Inspect Bots & Tools, then use check with the original preview and numeric bot ID. Do not create again.";

async fn connect(
    region: Region,
    operator: &str,
    path: &Path,
    fixture: Option<&str>,
) -> Result<(Api, super::provider::Identity)> {
    let token = journal::token(path)?;
    let api = Api::new(region, &token, fixture).context("cannot build Cliq setup client")?;
    let identity = api
        .identity(operator)
        .await
        .context("cannot verify this Zoho operator and active Cliq membership")?;
    Ok((api, identity))
}

pub(super) async fn identify(
    region: Region,
    operator: &str,
    path: &Path,
    fixture: Option<&str>,
) -> Result<Value> {
    let (_, identity) = connect(region, operator, path, fixture).await?;
    Ok(serde_json::to_value(identity)?)
}

async fn lookup(api: &Api, plan: &Plan) -> Result<Option<Bot>> {
    tokio::time::timeout(Duration::from_secs(30), api.lookup(plan))
        .await
        .ok()
        .flatten()
        .context("could not establish a unique name from a complete Cliq bot list")
}

pub(super) enum Mode<'a> {
    Create(&'a str),
    Check(&'a str),
}

pub(super) async fn execute(
    access: &Access,
    mode: Mode<'_>,
    fixture: Option<&str>,
) -> Result<Value> {
    let journal = Journal::open(&access.preview)?;
    let prior = journal.pinned()?;
    let plan = &journal.plan;
    match mode {
        Mode::Create(confirm) => {
            ensure!(
                confirm == journal.digest,
                "confirmation differs from the Cliq registration review"
            );
            ensure!(prior.is_none(), "bot identity already recorded; use check");
        }
        Mode::Check(id) => {
            ensure!(
                super::numeric(id),
                "use the numeric bot ID without the b- prefix"
            );
            ensure!(
                prior.as_ref().is_none_or(|bot| bot.id == id),
                "this ID differs from the registered Cliq bot"
            );
        }
    }
    let (api, identity) = connect(
        plan.region,
        &plan.operator_id,
        &access.user_access_token_file,
        fixture,
    )
    .await?;
    ensure!(
        identity.matches(plan),
        "the signed-in Zoho subject or Cliq organization does not match this review"
    );
    let observed = lookup(&api, plan).await?;
    let (status, bot) = match mode {
        Mode::Create(_) => {
            ensure!(
                observed.is_none(),
                "a matching name already exists; inspect it in Cliq before using check"
            );
            let request = plan.review()?;
            journal.claim()?;
            let bot = api
                .create(&request["review"]["request"], plan)
                .await
                .context(UNCERTAIN)?;
            journal.pin(&bot).context(UNCERTAIN)?;
            api.verify(&bot, plan).await.context(UNCERTAIN)?;
            ("created_private_bot_verified", bot)
        }
        Mode::Check(id) => {
            let bot = observed.context("bot not found; inspect Cliq before further action")?;
            ensure!(
                bot.id == id && prior.as_ref().is_none_or(|p| p == &bot),
                "bot no longer matches the selected identity"
            );
            api.verify(&bot, plan)
                .await
                .context("could not verify the private bot, creator, settings and subscribers")?;
            journal.pin(&bot)?;
            ("private_bot_matches", bot)
        }
    };
    Ok(
        json!({"status":status,"bot_id":bot.id,"unique_name":bot.unique_name,
        "organization_id":plan.organization_id,"operator_id":plan.operator_id,"sha256":journal.digest}),
    )
}
