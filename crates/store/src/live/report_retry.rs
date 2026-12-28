//! Rebuild a private outcome from one already verified receipt, never another effect.
use super::*;
use crate::work::{TaskWait, current_human, current_wait, recovery_sources_readable};
use crate::{Human, TaskView};

pub(crate) async fn restricted(tx: &mut Tx<'_>, task: Uuid) -> Result<bool, Error> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS(SELECT FROM outcome_report_retries WHERE task_id=$1)")
            .bind(task)
            .fetch_one(&mut **tx)
            .await?,
    )
}

pub(crate) fn recoverable(wait: Option<&TaskWait>) -> bool {
    matches!(
        wait,
        Some(
            TaskWait::TruncatedReply
                | TaskWait::InvalidReply
                | TaskWait::ReportInterrupted
                | TaskWait::ModelUnavailable { .. }
                | TaskWait::ModelAccess
                | TaskWait::UsageUnavailable { .. }
                | TaskWait::TimeLimit
        )
    )
}

impl Store {
    pub async fn retry_report(
        &self,
        human: &Human,
        id: Uuid,
        revision: i64,
        receipt: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let locked = crate::jobs::lock_task(&mut tx, id).await?;
        if !can_review(&mut tx, human.id, locked.team_id).await? {
            return Err(Error::Denied);
        }
        if locked.revision != revision
            || locked.state != "waiting"
            || crate::collaboration::unresolved_family(&mut tx, id).await?
        {
            return Err(Error::Conflict(
                "the task is no longer waiting for a report",
            ));
        }
        crate::peer_delegation::require_unbound(&mut tx, id).await?;
        let task: TaskView = sqlx::query_as(
            "SELECT id,seat_id,title,state,revision,created_at,updated_at FROM tasks WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if !recoverable(current_wait(&mut tx, &task).await?.as_ref()) {
            return Err(Error::Conflict(
                "only an incomplete model reply can be recovered",
            ));
        }
        let (model, scope) = proof(&mut tx, id, locked.seat_id, human.id, receipt).await?;
        crate::jobs::fence(&mut tx, &locked).await?;
        let next: i64 = sqlx::query_scalar(
            "UPDATE tasks SET state='queued',wake_on=NULL,revision=revision+1,
             ready_at=clock_timestamp(),updated_at=clock_timestamp() WHERE id=$1 RETURNING revision",
        ).bind(id).fetch_one(&mut *tx).await?;
        sqlx::query(
            "INSERT INTO outcome_report_retries
                    (task_id,revision,seat_id,model_id,reviewer_id,receipt_id,run_scope)
                    VALUES($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(id)
        .bind(next)
        .bind(locked.seat_id)
        .bind(model)
        .bind(human.id)
        .bind(receipt)
        .bind(scope)
        .execute(&mut *tx)
        .await?;
        crate::study::interrupt(&mut tx, locked.seat_id).await?;
        log(
            &mut tx,
            human.id,
            Some(id),
            "task.report_retry_requested",
            json!({"revision":next,"receipt":receipt,"model":model}),
        )
        .await?;
        current_human(&mut tx, human).await?;
        if !can_review(&mut tx, human.id, locked.team_id).await? {
            return Err(Error::Denied);
        }
        tx.commit().await?;
        Ok(())
    }
}

async fn proof(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
    actor: Uuid,
    receipt: Uuid,
) -> Result<(Uuid, String), Error> {
    let (model, team, scope): (Uuid,Uuid,String) = sqlx::query_as(
        "SELECT t.pinned_model,s.team_id,a.run_scope FROM tasks t JOIN seats s ON s.id=t.seat_id
         JOIN proposals p ON p.task_id=t.id JOIN attempts a ON a.proposal_id=p.id
         JOIN receipts r ON r.attempt_id=a.id
         WHERE t.id=$1 AND s.id=$2 AND s.mode IN ('supervised','autonomous')
           AND EXISTS(SELECT FROM intake i WHERE i.task_id=t.id AND i.provider='direct'
                      AND i.connection=t.requester_id)
           AND t.input=jsonb_build_object('request',t.input->'request')
           AND jsonb_typeof(t.input->'request')='string'
           AND r.attempt_id=$3 AND r.verified AND p.state='verified'
           AND a.outcome='verified' AND a.model_id=t.pinned_model AND a.seat_id=s.id
           AND a.run_scope IS NOT NULL
           AND (t.revision=p.revision+1 OR EXISTS(
                SELECT FROM outcome_report_retries x WHERE x.task_id=t.id AND x.revision=t.revision
                    AND x.receipt_id=r.attempt_id AND x.seat_id=t.seat_id))
           AND NOT EXISTS(SELECT FROM proposals WHERE task_id=t.id
                          AND id<>p.id AND state IN ('verified','proposed','dispatching','uncertain'))
           AND NOT EXISTS(SELECT FROM task_outcomes WHERE task_id=t.id AND revision=t.revision)",
    ).bind(task).bind(seat).bind(receipt).fetch_optional(&mut **tx).await?
      .ok_or(Error::Conflict("expected one verified receipt on the original assignment"))?;
    if !can_review(tx, actor, team).await?
        || !recovery_sources_readable(tx, task, seat, actor).await?
        || crate::qualification::run_fingerprint(tx, seat).await? != scope
    {
        return Err(Error::Denied);
    }
    crate::task_evidence::validate_for_model(tx, task, Some(model)).await?;
    Ok((model, scope))
}

pub(crate) async fn available(
    tx: &mut Tx<'_>,
    task: &TaskView,
    actor: Uuid,
    receipt: Uuid,
) -> Result<bool, Error> {
    if crate::collaboration::family_awaits_receipt(tx, task.id).await? {
        return Ok(false);
    }
    match proof(tx, task.id, task.seat_id, actor, receipt).await {
        Ok(_) => Ok(true),
        Err(Error::Denied | Error::Conflict(_) | Error::NotFound) => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) async fn reserve(
    tx: &mut Tx<'_>,
    lease: &Lease,
    ctx: &Context,
    visible: &[Observation],
    reservation: Uuid,
) -> Result<(), Error> {
    let Some(receipt) = lease.report_receipt() else {
        return Ok(());
    };
    if !visible.iter().any(|entry| entry.attempt_id == receipt) {
        return Err(Error::Denied);
    }
    sqlx::query(
        "UPDATE outcome_report_retries SET reservation_id=$4
                 WHERE task_id=$1 AND revision=$2 AND receipt_id=$3
                     AND reservation_id IS NULL RETURNING task_id",
    )
    .bind(lease.task_id)
    .bind(ctx.revision)
    .bind(receipt)
    .bind(reservation)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    recheck(tx, lease.task_id, receipt, reservation).await
}

pub(crate) async fn recheck(
    tx: &mut Tx<'_>,
    task: Uuid,
    receipt: Uuid,
    reservation: Uuid,
) -> Result<(), Error> {
    let (seat, model, reviewer, scope): (Uuid, Uuid, Uuid, String) = sqlx::query_as(
        "SELECT r.seat_id,r.model_id,r.reviewer_id,r.run_scope
         FROM outcome_report_retries r JOIN tasks t ON t.id=r.task_id AND t.revision=r.revision
         WHERE r.task_id=$1 AND r.receipt_id=$2 AND r.reservation_id=$3",
    )
    .bind(task)
    .bind(receipt)
    .bind(reservation)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    if proof(tx, task, seat, reviewer, receipt).await? != (model, scope) {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(super) async fn check_outcome(
    tx: &mut Tx<'_>,
    lease: &Lease,
    ctx: &Context,
    evidence: &[Uuid],
) -> Result<(), Error> {
    let Some(receipt) = lease.report_receipt() else {
        return Ok(());
    };
    if evidence != [receipt] {
        return Err(Error::Denied);
    }
    let reservation: Uuid = sqlx::query_scalar(
        "SELECT r.reservation_id FROM outcome_report_retries r
         JOIN model_reservations m ON m.id=r.reservation_id AND m.lease_generation=$4
         JOIN model_calls c ON c.reservation_id=m.id AND c.status='success' AND c.purpose='task'
         WHERE r.task_id=$1 AND r.revision=$2 AND r.receipt_id=$3",
    )
    .bind(lease.task_id)
    .bind(ctx.revision)
    .bind(receipt)
    .bind(lease.generation)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    recheck(tx, lease.task_id, receipt, reservation).await
}
