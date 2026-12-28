//! A terminal can review an ordinary proposal but cannot attest a device.
use anyhow::{Context, bail, ensure};
use openemployee_domain::Effect;
use openemployee_store::PendingReview;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{path::PathBuf, time::Duration};
use uuid::Uuid;

#[derive(clap::Args)]
pub(crate) struct Args {
    task: Uuid,
    /// Company HTTPS origin, without an API path.
    #[arg(long)]
    origin: String,
    /// Private local session file (0600).
    #[arg(long)]
    token_file: PathBuf,
    /// Record approval only if the current proposal still has this digest.
    #[arg(long, value_name = "DIGEST")]
    approve: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Review {
    WorkDesk {
        task_id: Uuid,
    },
    Pending {
        task_id: Uuid,
        proposal_id: Uuid,
        digest: String,
        connection_label: Option<String>,
        effect: Effect,
    },
}

impl Review {
    pub(crate) fn from_proposal(task_id: Uuid, proposal: PendingReview) -> Self {
        if proposal.requires_session_proof {
            return Self::WorkDesk { task_id };
        }
        Self::Pending {
            task_id,
            proposal_id: proposal.id,
            digest: proposal.digest,
            connection_label: proposal.connection_label,
            effect: proposal.effect.0,
        }
    }
}

const UNCERTAIN: &str =
    "Approval was not confirmed. Check the task in Work Desk before trying again.";

pub(crate) async fn run(args: Args) -> anyhow::Result<()> {
    let origin = openemployee_store::checked_endpoint(&args.origin)
        .map_err(|_| anyhow::anyhow!("Use the company HTTPS origin."))?;
    ensure!(
        args.origin.strip_suffix('/').unwrap_or(&args.origin)
            == origin.origin().ascii_serialization(),
        "Use only the company origin, without a path."
    );
    let token = crate::private_file(&args.token_file)?;
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(20))
        .build()?;
    let mut response = client
        .get(origin.join(&format!("api/v1/tasks/{}/review", args.task))?)
        .bearer_auth(&*token)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Could not reach the company review service."))?;
    match response.status() {
        StatusCode::OK => {}
        StatusCode::UNAUTHORIZED => bail!("A valid session is required."),
        StatusCode::NOT_FOUND | StatusCode::FORBIDDEN => bail!("No review is available to you."),
        _ => bail!("The company review service is unavailable."),
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.context("Review interrupted")? {
        ensure!(body.len() + chunk.len() <= 128 * 1024, "Review too large");
        body.extend_from_slice(&chunk);
    }
    let review: Review = serde_json::from_slice(&body)
        .map_err(|_| anyhow::anyhow!("Could not read the pending review."))?;
    match &review {
        Review::WorkDesk { task_id } => {
            ensure!(*task_id == args.task, "Unexpected task");
            let url = origin.join(&format!("?task={task_id}"))?;
            ensure!(
                args.approve.is_none(),
                "Verify your device in Work Desk: {url}"
            );
            println!(
                "{}",
                json!({"status":"work_desk", "task_id":task_id, "url":url.as_str()})
            );
        }
        Review::Pending {
            task_id,
            proposal_id,
            digest,
            effect,
            ..
        } => {
            ensure!(
                *task_id == args.task
                    && digest.len() == 64
                    && digest.bytes().all(|b| b.is_ascii_hexdigit())
                    && effect.check().is_ok(),
                "Invalid review"
            );
            let Some(expected) = args.approve else {
                println!("{}", serde_json::to_string_pretty(&review)?);
                return Ok(());
            };
            ensure!(
                expected == *digest,
                "Review the current proposal before approving."
            );
            let response = client
                .post(origin.join(&format!("api/v1/proposals/{proposal_id}/approve"))?)
                .bearer_auth(&*token)
                .json(&json!({ "digest":digest }))
                .send()
                .await
                .map_err(|_| anyhow::anyhow!(UNCERTAIN))?;
            match response.status() {
                StatusCode::NO_CONTENT => println!(
                    "{}",
                    json!({"status":"approved", "task_id":task_id, "proposal_id":proposal_id})
                ),
                StatusCode::CONFLICT
                | StatusCode::FORBIDDEN
                | StatusCode::UNAUTHORIZED
                | StatusCode::NOT_FOUND => {
                    bail!("Approval refused. Review the current task in Work Desk.")
                }
                _ => bail!(UNCERTAIN),
            }
        }
    }
    Ok(())
}
