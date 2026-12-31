//! A Confluence correction is a separate owner-requested task. The seat
//! never gets a generic revert tool or a model-controlled replacement.
use crate::{
    Error, Human, Store, TaskView,
    jobs::lock_task,
    peer_delegation,
    work::{Tx, log},
};
use openemployee_domain::{
    Effect, RolePack,
    presets::jobs::{
        CONFLUENCE,
        confluence::{self, READ, RESTORE},
    },
};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

#[derive(FromRow)]
struct Original {
    task: Uuid,
    team: Uuid,
    policy: i64,
    approved_digest: String,
    approved_revision: i64,
    approved_policy: i64,
    role: Json<RolePack>,
    connection: Uuid,
    resource: String,
    effect: Json<Effect>,
    evidence: Value,
}

pub(crate) async fn require_owner(tx: &mut Tx<'_>, actor: &Human, team: Uuid) -> Result<(), Error> {
    peer_delegation::authenticated(tx, actor).await?;
    if !peer_delegation::owner(tx, actor.id, team).await? {
        return Err(Error::Denied);
    }
    Ok(())
}

// Keep the first inverse rule deliberately narrow: a completed standalone
// request, no delegated work or knowledge copied into the correction.
async fn original(tx: &mut Tx<'_>, seat: Uuid, attempt: Uuid) -> Result<(Original, Effect), Error> {
    let row: Original = sqlx::query_as(
        "SELECT t.id AS task,s.team_id AS team,s.policy_revision AS policy,
            v.pack AS role,a.connection,a.resource,p.effect,r.evidence,
            p.digest AS approved_digest,p.revision AS approved_revision,p.policy_revision AS approved_policy
         FROM attempts a JOIN proposals p ON p.id=a.proposal_id
         JOIN receipts r ON r.attempt_id=a.id
         JOIN tasks t ON t.id=p.task_id AND t.seat_id=a.seat_id
         JOIN seats s ON s.id=a.seat_id
         JOIN principals agent ON agent.id=s.principal_id AND agent.enabled
         JOIN role_versions v ON v.role=s.role AND v.digest=s.role_digest
         JOIN approvals approved ON approved.proposal_id=p.id AND approved.digest=p.digest
         WHERE a.id=$1 AND a.seat_id=$2 AND a.outcome='verified' AND p.state='verified'
           AND r.verified AND p.effect->>'capability'='knowledge.page.review'
           AND t.state='done' AND t.parent_id IS NULL AND NOT s.paused AND NOT s.release_pending
           AND s.mode IN ('supervised','autonomous')
           AND EXISTS(SELECT FROM intake i WHERE i.task_id=t.id AND i.provider='direct')
           AND NOT EXISTS(SELECT FROM tracker_links x WHERE x.task_id=t.id)
           AND NOT EXISTS(SELECT FROM task_knowledge_dependencies d WHERE d.task_id=t.id)
         FOR SHARE OF a,p,r,t,s,agent,approved",
    )
    .bind(attempt)
    .bind(seat)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    let effect = &row.effect.0;
    if effect.target.connection != row.connection
        || effect.target.resource != row.resource
        || effect.digest(row.task, row.approved_revision, row.approved_policy)
            != row.approved_digest
    {
        return Err(Error::Denied);
    }
    let inverse = confluence::inverse(attempt, effect, &row.evidence).ok_or(Error::Denied)?;
    let read = Effect {
        capability: READ.into(),
        target: effect.target.clone(),
        arguments: Default::default(),
    };
    let controls = super::controls(tx).await?;
    if !controls.allows_source(&format!("connection.{}", row.connection.simple()))
        || controls.require_review.contains(READ)
    {
        return Err(Error::Denied);
    }
    let grants = super::grants_for(tx, seat).await?;
    let now = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    for operation in [&read, effect, &inverse] {
        if !row.role.capabilities.contains(&operation.capability)
            || !controls.allows_effect(&operation.capability)
            || !grants.iter().any(|g| g.matches(operation, now))
            || super::operation(tx, operation).await?.provider != CONFLUENCE
        {
            return Err(Error::Denied);
        }
    }
    if grants
        .iter()
        .any(|g| g.matches(&read, now) && g.require_review)
    {
        return Err(Error::Denied);
    }
    Ok((row, inverse))
}

pub(crate) async fn available(
    tx: &mut Tx<'_>,
    task: &TaskView,
    attempt: Uuid,
) -> Result<bool, Error> {
    match original(tx, task.seat_id, attempt).await {
        Ok((row, _)) => Ok(row.task == task.id),
        Err(Error::Denied | Error::Invalid(_) | Error::Domain(_) | Error::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

pub(crate) async fn visible(
    tx: &mut Tx<'_>,
    actor: &Human,
    team: Uuid,
    task: &TaskView,
    effect: &Effect,
) -> Result<bool, Error> {
    if effect.capability != RESTORE {
        return Ok(true);
    }
    let access = async {
        require_owner(tx, actor, team).await?;
        check(tx, task.seat_id, task.id, effect, None).await
    }
    .await;
    match access {
        Ok(()) => Ok(true),
        Err(Error::Denied | Error::Invalid(_) | Error::Domain(_) | Error::Conflict(_)) => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) async fn check(
    tx: &mut Tx<'_>,
    seat: Uuid,
    task: Uuid,
    effect: &Effect,
    approval: Option<Uuid>,
) -> Result<(), Error> {
    if effect.capability != RESTORE {
        return Ok(());
    }
    let id = effect
        .arguments
        .get("original_attempt")
        .and_then(Value::as_str)
        .and_then(|v| Uuid::parse_str(v).ok())
        .ok_or(Error::Denied)?;
    let (row, expected) = original(tx, seat, id).await?;
    if &expected != effect
        || !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM tasks t JOIN intake i ON i.task_id=t.id
            WHERE t.id=$1 AND t.seat_id=$2 AND t.parent_id=$3 AND i.provider=$4
            AND i.connection=$5 AND i.event_id=$6)",
        )
        .bind(task)
        .bind(seat)
        .bind(row.task)
        .bind(RESTORE)
        .bind(row.connection)
        .bind(id.to_string())
        .fetch_one(&mut **tx)
        .await?
    {
        return Err(Error::Denied);
    }
    if let Some(proposal) = approval {
        let (actor,session) = sqlx::query_as(
            "SELECT a.actor_id,a.reviewer_session FROM approvals a JOIN proposals p ON p.id=a.proposal_id
             JOIN tasks t ON t.id=p.task_id AND p.revision=t.revision
             WHERE p.id=$1 AND p.task_id=$2 AND p.effect=$3 AND a.digest=p.digest
               AND a.expires_at>clock_timestamp() AND p.policy_revision=$4
             FOR SHARE OF a,p")
            .bind(proposal).bind(task).bind(Json(effect)).bind(row.policy)
            .fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
        require_owner(tx, &Human { id: actor, session }, row.team).await?;
    }
    Ok(())
}

impl Store {
    /// Create (or reopen) the unique review for this receipt. This does not
    /// approve the correction, call a model or contact the provider.
    pub async fn request_review_correction(
        &self,
        actor: &Human,
        source: Uuid,
        revision: i64,
        attempt: Uuid,
    ) -> Result<TaskView, Error> {
        let mut tx = self.pool.begin().await?;
        let old = lock_task(&mut tx, source).await?;
        require_owner(&mut tx, actor, old.team_id).await?;
        if old.revision != revision || old.state != "done" {
            return Err(Error::Conflict("the original task has changed"));
        }
        let (row, effect) = original(&mut tx, old.seat_id, attempt).await?;
        if row.task != source || !crate::task_evidence::readable(&mut tx, source, actor.id).await? {
            return Err(Error::Denied);
        }
        let old_review: Option<TaskView> = sqlx::query_as(
            "SELECT t.id,t.seat_id,t.title,t.state,t.revision,t.created_at,t.updated_at
             FROM intake i JOIN tasks t ON t.id=i.task_id
             WHERE i.provider=$1 AND i.connection=$2 AND i.event_id=$3 AND t.parent_id=$4 AND t.seat_id=$5",
        )
        .bind(RESTORE)
        .bind(row.connection)
        .bind(attempt.to_string())
        .bind(source)
        .bind(old.seat_id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(review) = old_review {
            tx.commit().await?;
            return Ok(review);
        }
        let task = Uuid::new_v4();
        let proposal = Uuid::new_v4();
        let view: TaskView = sqlx::query_as(
            "INSERT INTO tasks(id,seat_id,requester_id,title,input,parent_id,state)
                VALUES($1,$2,$3,'Restore a Confluence page review',$4,$5,'waiting_approval')
                RETURNING id,seat_id,title,state,revision,created_at,updated_at",
        )
        .bind(task)
        .bind(old.seat_id)
        .bind(actor.id)
        .bind(json!({"review_correction":attempt}))
        .bind(source)
        .fetch_one(&mut *tx)
        .await?;
        let digest = effect.digest(task, view.revision, row.policy);
        sqlx::query(
            "INSERT INTO intake(provider,connection,event_id,input_digest,task_id)
                     VALUES($1,$2,$3,$4,$5)",
        )
        .bind(RESTORE)
        .bind(row.connection)
        .bind(attempt.to_string())
        .bind(&digest)
        .bind(task)
        .execute(&mut *tx)
        .await?;
        let digest = crate::task_evidence::effect_digest(&mut tx, task, &effect, digest).await?;
        sqlx::query(
            "INSERT INTO proposals(id,task_id,revision,policy_revision,digest,effect,state)
                     VALUES ($1,$2,$3,$4,$5,$6,'proposed')",
        )
        .bind(proposal)
        .bind(task)
        .bind(view.revision)
        .bind(row.policy)
        .bind(&digest)
        .bind(Json(&effect))
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            actor.id,
            Some(source),
            "review.correction_requested",
            json!({"original_attempt":attempt,"correction_task":task}),
        )
        .await?;
        log(
            &mut tx,
            actor.id,
            Some(task),
            "effect.waiting_approval",
            json!({"proposal_id":proposal,"original_attempt":attempt,"source_task":source}),
        )
        .await?;
        tx.commit().await?;
        Ok(view)
    }
}

// Stop at a normal human outcome review. No second model turn can invent a
// follow-up write after the correction or a read-only reconciliation.
pub(super) async fn outcome(tx: &mut Tx<'_>, task: Uuid, attempt: Uuid) -> Result<(), Error> {
    sqlx::query(
        "INSERT INTO task_outcomes(task_id, revision, report, evidence, proposed_by)
         SELECT t.id,t.revision,'The previous Confluence review marker was restored. The page content was unchanged.',ARRAY[$2::uuid],s.principal_id
         FROM tasks t JOIN seats s ON s.id=t.seat_id WHERE t.id=$1")
        .bind(task).bind(attempt).execute(&mut **tx).await?;
    sqlx::query("UPDATE tasks SET state='waiting' WHERE id=$1")
        .bind(task)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
