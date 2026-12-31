//! Local CLI parity for inspecting and controlling bounded swarm runs.

use anyhow::{Result, bail};
use clap::Subcommand;
use openemployee_domain::{
    Effect, canonical_json, sha256,
    swarm::{SwarmPlan, SwarmStatus},
};
use openemployee_store::{Store, SwarmSettlement};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

mod operator;

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Serve local MCP over stdin/stdout; writes require explicit opt-in.
    OperatorMcp {
        #[arg(long)]
        allow_control: bool,
    },
    /// Validate a plan locally without saving it.
    Validate {
        plan: PathBuf,
    },
    /// Create an immutable revision or replay the exact same request.
    Create {
        plan: PathBuf,
    },
    /// Inspect saved plans visible to this human.
    Plans,
    /// Show recent runs, including paused or finished runs after a restart.
    Runs,
    /// Check dependencies without dispatching.
    Preview {
        plan: Uuid,
    },
    /// Queue and schedule the current revision. Returns an existing active run on replay.
    Start {
        plan: Uuid,
        /// Reject a plan edited since preview.
        #[arg(long)]
        plan_digest: Option<String>,
    },
    /// Show current attempts, waits, readbacks, and reserved capacity.
    Control {
        run: Uuid,
    },
    Pause {
        run: Uuid,
    },
    Resume {
        run: Uuid,
    },
    Cancel {
        run: Uuid,
    },
    /// Replace a failed execution within its retry allowance.
    Retry {
        child: Uuid,
    },
    /// Hand over to a fresh execution on an authorized seat.
    Takeover {
        child: Uuid,
        seat: Uuid,
    },
    /// Request provider readback of the original attempt without another write.
    Reconcile {
        attempt: Uuid,
    },
    /// Accept an exact proposal after checking its reviewed digest.
    Approve {
        proposal: Uuid,
        digest: String,
    },
    /// Print the complete redacted run snapshot and evidence state.
    Snapshot {
        run: Uuid,
    },
    /// Print the canonical evidence manifest and its SHA-256 digest.
    Evidence {
        run: Uuid,
    },
    /// Pause, resume or finish a run after the normal checks pass.
    Status {
        run: Uuid,
        status: String,
    },
    /// Fence every active child and cancel a run atomically.
    EmergencyStop {
        run: Uuid,
    },
    /// Submit a child effect through the normal broker proposal path.
    Effect {
        child: Uuid,
        lease_token: Uuid,
        destination: String,
        /// JSON file containing an Effect object.
        effect: PathBuf,
    },
    /// Reserve a unique allowance, given a JSON usage ceiling.
    Reserve {
        run: Uuid,
        reservation_id: Uuid,
        usage: PathBuf,
    },
    /// Settle only the identified allowance, given actual JSON usage.
    Settle {
        run: Uuid,
        reservation_id: Uuid,
        usage: PathBuf,
    },
}

pub(crate) async fn run(
    database_url: &str,
    action: Action,
    token_file: &Path,
    key_file: Option<&Path>,
) -> Result<()> {
    let store = Store::open(database_url).await?;
    if let Action::OperatorMcp { allow_control } = action {
        let token = crate::private_file(token_file)?;
        return operator::serve(&store, &token, allow_control, key_file).await;
    }
    let human = crate::local_session(&store, token_file).await?;
    match action {
        Action::OperatorMcp { .. } => unreachable!("handled before command dispatch"),
        Action::Validate { plan } => {
            let input: SwarmPlan = serde_json::from_slice(&fs::read(plan)?)?;
            input.validate()?;
            println!(
                "{}",
                json!({"valid":true,"plan_digest":input.digest(),"revision":input.revision})
            );
        }
        Action::Create { plan } => {
            let input: SwarmPlan = serde_json::from_slice(&fs::read(plan)?)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&store.create_swarm_plan(&human, input).await?)?
            );
        }
        Action::Plans => println!(
            "{}",
            serde_json::to_string_pretty(&store.swarm_plans(&human).await?)?
        ),
        Action::Runs => println!(
            "{}",
            serde_json::to_string_pretty(&store.mobile_runs(&human).await?)?
        ),
        Action::Preview { plan } => {
            let (plan, ready) = store.swarm_plan_preview(&human, plan).await?;
            println!(
                "{}",
                json!({"plan":plan,"plan_digest":plan.digest(),"ready_nodes":ready})
            );
        }
        Action::Start { plan, plan_digest } => {
            let run = store
                .start_swarm_revision(&human, plan, plan_digest.as_deref())
                .await?;
            if matches!(run.status, SwarmStatus::Queued | SwarmStatus::Running) {
                store.schedule_swarm(&human, run.id).await?;
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&store.swarm_snapshot(&human, run.id).await?.run)?
            );
        }
        Action::Control { run } => println!("{}", store.swarm_control(&human, run).await?),
        Action::Pause { run } | Action::Resume { run } | Action::Cancel { run } => {
            let state = match action {
                Action::Pause { .. } => SwarmStatus::Paused,
                Action::Resume { .. } => SwarmStatus::Running,
                _ => SwarmStatus::Canceled,
            };
            store.set_swarm_status(&human, run, state).await?;
            println!("{}", json!({"run":run,"status":state}));
        }
        Action::Retry { child } | Action::Takeover { child, .. } => {
            let seat = if let Action::Takeover { seat, .. } = action {
                Some(seat)
            } else {
                None
            };
            let next = store.replace_swarm_child(&human, child, seat).await?;
            println!("{}", json!({"replaced":child,"child":next}));
        }
        Action::Approve { proposal, digest } => {
            store.approve(&human, proposal, &digest).await?;
            println!("{}", json!({"approved":proposal}));
        }
        Action::Reconcile { attempt } => {
            let verified = reconcile(&store, &human, attempt, key_file).await?;
            println!("{}", json!({"attempt":attempt,"verified":verified}));
        }
        Action::Snapshot { run } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&store.swarm_snapshot(&human, run).await?)?
            );
        }
        Action::Evidence { run } => {
            let snapshot = store.swarm_snapshot(&human, run).await?;
            println!("{}", serde_json::to_string_pretty(&manifest(snapshot))?);
        }
        Action::Status { run, status } => {
            let status = serde_json::from_value::<SwarmStatus>(serde_json::Value::String(status))
                .map_err(|_| anyhow::anyhow!("status must be queued, running, paused, canceling, completed, failed, or canceled"))?;
            if matches!(status, SwarmStatus::Draft) {
                bail!("a run cannot be moved back to draft");
            }
            store.set_swarm_status(&human, run, status).await?;
            println!("{}", json!({"ok":true,"run":run,"status":status}));
        }
        Action::EmergencyStop { run } => {
            store.emergency_stop_swarm(&human, run).await?;
            println!("{}", json!({"ok":true,"run":run,"status":"canceled"}));
        }
        Action::Effect {
            child,
            lease_token,
            destination,
            effect,
        } => {
            let effect: Effect = serde_json::from_slice(&fs::read(effect)?)?;
            let proposal = store
                .propose_swarm_effect(&human, child, lease_token, &destination, effect)
                .await?;
            println!("{}", json!({"ok":true,"child":child,"proposal":proposal}));
        }
        Action::Reserve {
            run,
            reservation_id,
            usage,
        } => {
            let estimate: SwarmSettlement = serde_json::from_slice(&fs::read(usage)?)?;
            store
                .reserve_swarm_budget(&human, run, reservation_id, estimate)
                .await?;
            println!(
                "{}",
                json!({"ok":true,"run":run,"reservation":reservation_id})
            );
        }
        Action::Settle {
            run,
            reservation_id,
            usage,
        } => {
            let actual: SwarmSettlement = serde_json::from_slice(&fs::read(usage)?)?;
            store
                .settle_swarm_budget(&human, run, reservation_id, actual)
                .await?;
            println!(
                "{}",
                json!({"ok":true,"run":run,"reservation":reservation_id,"settled":true})
            );
        }
    }
    Ok(())
}

async fn reconcile(
    store: &Store,
    human: &openemployee_store::Human,
    attempt: Uuid,
    key_file: Option<&Path>,
) -> Result<bool> {
    let verified = if store.require_fixture().await.is_ok() {
        store.reconcile_fixture(human, attempt).await?
    } else {
        let key = key_file
            .map(openemployee_store::Keyring::load)
            .transpose()?;
        crate::execute::Runtime::new(std::time::Duration::from_secs(20))?
            .reconcile(store, human, attempt, key.as_ref())
            .await?
    };
    Ok(verified)
}

pub(crate) fn manifest(snapshot: openemployee_domain::swarm::SwarmSnapshot) -> serde_json::Value {
    let mut manifest = json!(snapshot);
    manifest["schema"] = json!("openemployee.swarm-evidence.v1");
    let digest = sha256(&canonical_json(&manifest));
    json!({"manifest":manifest,"sha256":digest})
}
