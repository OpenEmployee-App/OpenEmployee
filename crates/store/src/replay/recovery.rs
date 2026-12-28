//! Reviewer-only model selection. Inspection and restart evaluate the same
//! candidate without acquiring a lease, issuing a model call or reading a key.
use crate::{
    Error, Human, Store,
    jobs::{TaskLock, fence, lock_task},
    work::{Tx, can_review, current_human, log, recovery_sources_readable},
};
use openemployee_domain::integrations::ModelProfile;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRestart {
    pub revision: i64,
    pub expected_model: Uuid,
    pub model: Uuid,
}

#[derive(Debug, Serialize)]
pub struct TaskModelRecovery {
    task_id: Uuid,
    revision: i64,
    current: DisplayModel,
    alternative: Option<DisplayModel>,
    blocked: Option<Block>,
}

#[derive(Debug, Serialize)]
struct DisplayModel {
    id: Uuid,
    label: String,
    kind: Kind,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Primary,
    Backup,
    Previous,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Block {
    Checkpoint,
    Handoff,
    NotConfigured,
    Unavailable,
    ReplayRequired,
    Access,
}

impl Block {
    fn error(self) -> Error {
        match self {
            Self::Checkpoint => {
                Error::Conflict("restart requires the current task and a safe checkpoint")
            }
            Self::Handoff => {
                Error::Conflict("the named delegation must be reviewed or withdrawn first")
            }
            Self::NotConfigured => {
                Error::Conflict("the model is not a configured alternative to the current pin")
            }
            Self::Unavailable | Self::ReplayRequired => {
                Error::Conflict("the alternate model is unavailable or needs verified role replay")
            }
            Self::Access => Error::Denied,
        }
    }
}

#[derive(FromRow)]
struct RestartSeat {
    role: String,
    role_digest: String,
    primary_model: Option<Uuid>,
    fallback_model: Option<Uuid>,
    pinned_model: Uuid,
    label: String,
    route: Option<Uuid>,
    mailbox: Option<Uuid>,
    discovered: bool,
}

impl RestartSeat {
    fn kind(&self, id: Uuid) -> Kind {
        if self.primary_model == Some(id) {
            Kind::Primary
        } else if self.fallback_model == Some(id) {
            Kind::Backup
        } else {
            Kind::Previous
        }
    }
}

async fn reviewer(tx: &mut Tx<'_>, human: &Human, task: &TaskLock) -> Result<(), Error> {
    current_human(tx, human).await?;
    if !can_review(tx, human.id, task.team_id).await?
        || !recovery_sources_readable(tx, task.id, task.seat_id, human.id).await?
    {
        return Err(Error::NotFound);
    }
    Ok(())
}

async fn seat(tx: &mut Tx<'_>, task: Uuid) -> Result<Option<RestartSeat>, Error> {
    Ok(sqlx::query_as(
        "SELECT s.role,s.role_digest,s.primary_model,s.fallback_model,t.pinned_model,
                m.profile->>'label' AS label,
                (SELECT connection_id FROM task_reply_routes WHERE task_id=t.id) AS route,
                (SELECT connection_id FROM mail_items WHERE task_id=t.id) AS mailbox,
                EXISTS(SELECT 1 FROM discovered_work WHERE task_id=t.id) AS discovered
         FROM tasks t JOIN seats s ON s.id=t.seat_id JOIN principals p ON p.id=s.principal_id
         JOIN model_profiles m ON m.id=t.pinned_model
         WHERE t.id=$1 AND p.enabled AND s.mode<>'replay' FOR SHARE OF p",
    )
    .bind(task)
    .fetch_optional(&mut **tx)
    .await?)
}

enum Choice {
    Offer(DisplayModel),
    Blocked(Block),
}

async fn candidate(
    tx: &mut Tx<'_>,
    task: &TaskLock,
    seat: &RestartSeat,
    model: Uuid,
) -> Result<Choice, Error> {
    #[derive(FromRow)]
    struct Candidate {
        profile: Json<ModelProfile>,
        replayed: bool,
    }
    let row: Option<Candidate> = sqlx::query_as(
        "SELECT m.profile,EXISTS(SELECT 1 FROM model_replay_checks r
             WHERE r.profile_id=m.id AND r.role=$2 AND r.role_digest=$3 FOR SHARE OF r) AS replayed
         FROM model_profiles m WHERE m.id=$1 AND m.enabled
         AND (m.unavailable_until IS NULL OR m.unavailable_until<=clock_timestamp()) FOR SHARE OF m",
    ).bind(model).bind(&seat.role).bind(&seat.role_digest).fetch_optional(&mut **tx).await?;
    let Some(Candidate {
        profile: Json(profile),
        replayed,
    }) = row
    else {
        return Ok(Choice::Blocked(Block::Unavailable));
    };
    if !profile.available_to(task.team_id, task.seat_id) {
        return Ok(Choice::Blocked(Block::Access));
    }
    if !replayed {
        return Ok(Choice::Blocked(Block::ReplayRequired));
    }
    let controls = crate::live::controls(tx).await?;
    let allows = |tag: &str| profile.data.permits(tag) && controls.allows_source(tag);
    if !allows("human.request")
        || [seat.route, seat.mailbox]
            .into_iter()
            .flatten()
            .any(|id| !allows(&format!("connection.{}", id.simple())))
        || seat.mailbox.is_some() && !allows(crate::mail::SOURCE)
    {
        return Ok(Choice::Blocked(Block::Access));
    }
    let access = async {
        if seat.discovered {
            crate::discovery::recovery(tx, task.id, task.seat_id, &profile.data).await?;
        }
        crate::task_evidence::validate_for_model(tx, task.id, Some(model)).await
    }
    .await;
    match access {
        Ok(()) => Ok(Choice::Offer(DisplayModel {
            id: model,
            label: profile.label,
            kind: seat.kind(model),
        })),
        Err(Error::Denied | Error::Conflict(_)) => Ok(Choice::Blocked(Block::Access)),
        Err(error) => Err(error),
    }
}

async fn choice(
    tx: &mut Tx<'_>,
    task: &TaskLock,
    seat: &RestartSeat,
    requested: Option<Uuid>,
) -> Result<Choice, Error> {
    if !matches!(
        task.state.as_str(),
        "waiting" | "queued" | "waiting_approval"
    ) || crate::live::report_retry::restricted(tx, task.id).await?
        || !crate::releases::at_checkpoint(tx, task.seat_id).await?
    {
        return Ok(Choice::Blocked(Block::Checkpoint));
    }
    match crate::peer_delegation::require_unbound(tx, task.id).await {
        Ok(()) => {}
        Err(Error::Conflict(_)) => return Ok(Choice::Blocked(Block::Handoff)),
        Err(error) => return Err(error),
    }
    // The planner always requires a primary, even for work pinned to a backup.
    if seat.primary_model.is_none() {
        return Ok(Choice::Blocked(Block::NotConfigured));
    }
    // A transferred task can still be pinned to a previous seat's model.
    // Inspect the current primary first. Never substitute a different target on POST.
    let mut reason = None;
    for model in [seat.primary_model, seat.fallback_model]
        .into_iter()
        .flatten()
    {
        if model == seat.pinned_model || requested.is_some_and(|id| id != model) {
            continue;
        }
        match candidate(tx, task, seat, model).await? {
            offer @ Choice::Offer(_) => return Ok(offer),
            Choice::Blocked(block) => {
                reason.get_or_insert(block);
            }
        }
    }
    Ok(Choice::Blocked(reason.unwrap_or(Block::NotConfigured)))
}

impl Store {
    pub async fn model_recovery(
        &self,
        human: &Human,
        id: Uuid,
    ) -> Result<TaskModelRecovery, Error> {
        let mut tx = self
            .pool
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        current_human(&mut tx, human).await?;
        // Follow the executor's seat-before-task lock order without taking an
        // exclusive lock or changing the lease, generation, history or pin.
        let task: TaskLock = sqlx::query_as(
            "WITH owner AS MATERIALIZED (
                SELECT s.id,s.team_id FROM seats s JOIN tasks t ON t.seat_id=s.id
                WHERE t.id=$1 FOR SHARE OF s
             ) SELECT t.id,t.seat_id,o.team_id,t.requester_id,t.revision,t.state FROM tasks t
             JOIN owner o ON o.id=t.seat_id WHERE t.id=$1
             AND t.state NOT IN ('done','closed','canceled') FOR SHARE OF t",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        reviewer(&mut tx, human, &task).await?;
        let seat = seat(&mut tx, id).await?.ok_or(Error::NotFound)?;
        let (alternative, blocked) = match choice(&mut tx, &task, &seat, None).await? {
            Choice::Offer(profile) => (Some(profile), None),
            Choice::Blocked(reason) => (None, Some(reason)),
        };
        // A source grant or reviewer session can expire while inspecting a model.
        reviewer(&mut tx, human, &task).await?;
        tx.commit().await?;
        Ok(TaskModelRecovery {
            task_id: id,
            revision: task.revision,
            current: DisplayModel {
                id: seat.pinned_model,
                kind: seat.kind(seat.pinned_model),
                label: seat.label,
            },
            alternative,
            blocked,
        })
    }

    pub async fn restart_model(
        &self,
        human: &Human,
        id: Uuid,
        request: ModelRestart,
    ) -> Result<(), Error> {
        if request.model == request.expected_model {
            return Err(Error::Invalid(
                "restart model must differ from the pinned model",
            ));
        }
        let mut tx = self
            .pool
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        current_human(&mut tx, human).await?;
        let task = lock_task(&mut tx, id).await?;
        reviewer(&mut tx, human, &task).await?;
        if task.revision != request.revision {
            return Err(Block::Checkpoint.error());
        }
        let seat = seat(&mut tx, id)
            .await?
            .ok_or(Block::NotConfigured.error())?;
        if seat.pinned_model != request.expected_model {
            return Err(Block::NotConfigured.error());
        }
        if let Choice::Blocked(block) = choice(&mut tx, &task, &seat, Some(request.model)).await? {
            return Err(block.error());
        }
        reviewer(&mut tx, human, &task).await?;
        fence(&mut tx, &task).await?;
        sqlx::query(
            "UPDATE tasks SET pinned_model=$2,plan_skills='{}',revision=revision+1,
             state='queued',wake_on=NULL,ready_at=clock_timestamp(),updated_at=clock_timestamp() WHERE id=$1",
        ).bind(id).bind(request.model).execute(&mut *tx).await?;
        crate::task_evidence::validate(&mut tx, id).await?;
        log(&mut tx, human.id, Some(id), "model.restarted", json!({
            "from":request.expected_model,"to":request.model,"previous_revision":request.revision
        })).await?;
        tx.commit().await?;
        Ok(())
    }
}
