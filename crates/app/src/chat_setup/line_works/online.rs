use super::{
    Access, Target,
    journal::{self, Journal},
    provider::Api,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;

const UNCERTAIN: &str = "LINE WORKS write unconfirmed. Keep the attempt record and use check with the same preview; do not repeat the POST.";

#[derive(PartialEq)]
pub(super) enum Mode<'a> {
    Register(&'a str),
    Enable(&'a str),
    Check,
}

pub(super) async fn execute(access: &Access, mode: Mode<'_>, root: &str) -> Result<Value> {
    let (target, review) = Target::load(&access.preview)?;
    let plan = &target.plan;
    let digest = review["sha256"].as_str().context("missing review digest")?;
    match mode {
        Mode::Register(confirm) => ensure!(
            target.bot_id.is_none() && digest == confirm,
            "review and confirm the tenant registration"
        ),
        Mode::Enable(confirm) => ensure!(
            target.bot_id.is_some() && digest == confirm,
            "review and confirm this domain and bot ID"
        ),
        Mode::Check => (),
    }
    let journal = Journal::open(&access.preview, plan)?;
    let pinned = journal.pinned()?;
    if let Some(bot) = target.bot_id {
        ensure!(
            pinned == Some(bot),
            "check the tenant preview in this directory before using this bot ID"
        );
    } else if mode != Mode::Check {
        ensure!(
            pinned.is_none(),
            "this bot already has a local identity record; use check"
        );
    }
    let token = journal::token(&access.user_access_token_file)?;
    let api = Api::connect(root, &token, plan)
        .await
        .context("cannot verify the active LINE WORKS domain administrator")?;
    let observed = tokio::time::timeout(Duration::from_secs(25), api.lookup(&plan.bot_name))
        .await
        .ok()
        .flatten()
        .context("cannot establish a unique bot name across the complete LINE WORKS list")?;
    let body = &review["review"]["request"];
    let expected = &review["review"]["required_bot"];
    let domain = plan.domain_id;
    let (bot, registered) = match mode {
        Mode::Register(_) => {
            ensure!(
                observed.is_none(),
                "this bot name is already registered; use check"
            );
            journal.claim(None, digest)?;
            let id = api.register(body).await.context(UNCERTAIN)?;
            journal.pin(id).context(UNCERTAIN)?;
            api.matches(id, expected).await.context(UNCERTAIN)?;
            ensure!(api.domain_state(id, domain).await == Some(false), UNCERTAIN);
            (id, false)
        }
        Mode::Check | Mode::Enable(_) => {
            let id = observed.context(
                "matching bot not found; inspect the tenant before taking further action",
            )?;
            ensure!(
                pinned.is_none_or(|v| v == id),
                "the observed bot differs from the journaled bot; do not act on a replacement"
            );
            api.matches(id, expected)
                .await
                .context("LINE WORKS bot settings differ or could not be verified")?;
            let enabled = api
                .domain_state(id, domain)
                .await
                .context("domain restrictions or empty membership could not be verified")?;
            if mode == Mode::Check {
                ensure!(
                    target.bot_id.is_none() || enabled,
                    "domain registration is not confirmed; inspect the existing attempt"
                );
                journal.pin(id)?;
                (id, enabled)
            } else {
                ensure!(!enabled, "domain already registered; use check");
                journal.claim(Some(id), digest)?;
                api.enable(id, domain, body).await.context(UNCERTAIN)?;
                api.matches(id, expected).await.context(UNCERTAIN)?;
                ensure!(api.domain_state(id, domain).await == Some(true), UNCERTAIN);
                (id, true)
            }
        }
    };
    Ok(json!({
        "bot_id":bot,"domain_id":domain,"sha256":digest,
        "status":if registered{"hidden_selected_only_no_members"}else{"tenant_only"},
    }))
}
