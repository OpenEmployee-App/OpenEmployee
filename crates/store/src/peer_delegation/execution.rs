use super::*;
use crate::work::{context, release, set_state};

pub enum PeerWork {
    Propose(Effect),
    Review(Uuid),
}

pub(crate) async fn approval(tx: &mut Tx<'_>, actor: &Human, task: Uuid) -> Result<(), Error> {
    if let Some(r) = review_scope(tx, actor, task).await? {
        validate(tx, &r).await?;
    }
    Ok(())
}

// Withdrawing a handoff prevents new effects, but the receiving team still
// has to check a possible earlier write. Keep the independent identity and
// exact binding checks; the result checker also requires current readback.
pub(crate) async fn reconciliation(
    tx: &mut Tx<'_>,
    actor: &Human,
    task: Uuid,
    seat: Uuid,
    effect: &Effect,
) -> Result<bool, Error> {
    let Some(r) = review_scope(tx, actor, task).await? else {
        return Ok(false);
    };
    if r.destination != seat || &r.acceptance.ok_or(Error::Denied)?.effect != effect {
        return Err(Error::Denied);
    }
    Ok(true)
}

async fn review_scope(tx: &mut Tx<'_>, actor: &Human, task: Uuid) -> Result<Option<Rule>, Error> {
    let record: Option<Rule> =
        sqlx::query_as("SELECT * FROM peer_delegations WHERE child_id=$1 FOR SHARE")
            .bind(task)
            .fetch_optional(&mut **tx)
            .await?;
    if let Some(r) = &record {
        authenticated(tx, actor).await?;
        if r.source_owner == actor.id {
            return Err(Error::Denied);
        }
        recipient_grant(tx, r, r.acceptance.as_ref().ok_or(Error::Denied)?).await?;
        authenticated(tx, actor).await?;
        // A valid sign-in can outlive the reviewer's team assignment.
        let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(r.destination)
            .fetch_one(&mut **tx)
            .await?;
        if !crate::work::can_review(tx, actor.id, team).await? {
            return Err(Error::Denied);
        }
    }
    Ok(record)
}

pub(crate) async fn require_unbound(tx: &mut Tx<'_>, task: Uuid) -> Result<(), Error> {
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM peer_delegations d
        JOIN tasks child ON child.id=d.child_id
        WHERE d.child_id=$1 OR (d.task_id=$1 AND d.verified_at IS NULL
            AND (d.revoked_at IS NULL OR child.state NOT IN ('done','closed','canceled'))))",
    )
    .bind(task)
    .fetch_one(&mut **tx)
    .await?
    {
        return Err(Error::Conflict(
            "the named delegation must be reviewed or withdrawn first",
        ));
    }
    Ok(())
}

pub(crate) async fn options(
    tx: &mut Tx<'_>,
    lease: &Lease,
    revision: i64,
) -> Result<Vec<Value>, Error> {
    // The source sees no recipient-side connection, action arguments or raw
    // result. A completed handoff supplies only its reviewed evidence ID.
    let row: Option<Rule> = sqlx::query_as(
        "SELECT * FROM peer_delegations WHERE task_id=$1
        AND source_seat=$2 AND recipient_owner IS NOT NULL AND revoked_at IS NULL
        AND ((task_revision=$3 AND child_id IS NULL AND expires_at>clock_timestamp())
          OR (task_revision+1=$3 AND verified_at IS NOT NULL)) ORDER BY task_revision DESC LIMIT 1",
    )
    .bind(lease.task_id)
    .bind(lease.seat_id)
    .bind(revision)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(r) = row else { return Ok(vec![]) };
    if r.verified_at.is_some() {
        return Ok(vec![
            json!({"status":"reviewed","evidence":r.id,"duty":r.offer.source_duty}),
        ]);
    }
    match accepted_ready(tx, &r).await {
        Ok(()) => Ok(vec![
            json!({"status":"available","id":r.id,"duty":r.offer.source_duty,
            "capability":r.offer.capability,"expires_at":r.expires_at}),
        ]),
        Err(Error::Denied | Error::Conflict(_)) => Ok(vec![]),
        Err(e) => Err(e),
    }
}

async fn child(tx: &mut Tx<'_>, lease: &Lease) -> Result<Option<Rule>, Error> {
    let record: Option<Rule> =
        sqlx::query_as("SELECT * FROM peer_delegations WHERE child_id=$1 FOR SHARE")
            .bind(lease.task_id)
            .fetch_optional(&mut **tx)
            .await?;
    if let Some(r) = &record {
        if r.destination != lease.seat_id
            || !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=$1 AND seat_id=$2 AND parent_id=$3
               AND requester_id=$4 AND state='running')",
            )
            .bind(lease.task_id)
            .bind(r.destination)
            .bind(r.task_id)
            .bind(r.source_principal)
            .fetch_one(&mut **tx)
            .await?
        {
            return Err(Error::Denied);
        }
        authorized_grant(tx, r, r.acceptance.as_ref().ok_or(Error::Denied)?).await?;
    }
    Ok(record)
}

pub(crate) async fn check_action(
    tx: &mut Tx<'_>,
    lease: &Lease,
    effect: &Effect,
    attempt: Option<Uuid>,
) -> Result<bool, Error> {
    let Some(r) = child(tx, lease).await? else {
        return Ok(false);
    };
    if &r.acceptance.as_ref().ok_or(Error::Denied)?.effect != effect
        || sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM attempts a JOIN proposals p ON p.id=a.proposal_id
            WHERE p.task_id=$1 AND a.id IS DISTINCT FROM $2::uuid)",
        )
        .bind(lease.task_id)
        .bind(attempt)
        .fetch_one(&mut **tx)
        .await?
    {
        return Err(Error::Denied);
    }
    Ok(true)
}

impl Store {
    pub async fn delegate_peer(&self, lease: &Lease, id: Uuid) -> Result<Uuid, Error> {
        let mut tx = self.postgres().begin().await?;
        let ctx = context(&mut tx, lease).await?;
        let r = rule(&mut tx, id).await?;
        if r.source_seat != lease.seat_id
            || r.source_principal != ctx.agent
            || r.task_id != lease.task_id
            || r.task_revision != ctx.revision
            || r.child_id.is_some()
        {
            return Err(Error::Denied);
        }
        if r.acceptance.is_none() {
            return Err(Error::Denied);
        }
        // Lock admission on the receiving seat. Never wait while holding a
        // source lease for a peer trying to delegate in the opposite direction.
        sqlx::query("SELECT id FROM seats WHERE id=$1 FOR UPDATE SKIP LOCKED")
            .bind(r.destination)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Conflict("recipient busy"))?;
        accepted_ready(&mut tx, &r).await?;
        crate::work::leased_context(&mut tx, lease).await?;
        if crate::collaboration::unresolved_family(&mut tx, lease.task_id).await? {
            return Err(Error::Conflict(
                "reconcile outstanding work before delegating",
            ));
        }
        let child = Uuid::new_v4();
        let input =
            json!({"assignment":{"instruction":r.offer.instruction,"duty":r.offer.recipient_duty}});
        sqlx::query(
            "INSERT INTO tasks(id,seat_id,requester_id,title,input,state,parent_id)
            VALUES($1,$2,$3,$4,$5,'queued',$6)",
        )
        .bind(child)
        .bind(r.destination)
        .bind(ctx.agent)
        .bind(&r.offer.title)
        .bind(input)
        .bind(lease.task_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO intake(provider,connection,event_id,input_digest,task_id)
            VALUES('peer',$1,$2,$3,$4)",
        )
        .bind(ctx.agent)
        .bind(id.to_string())
        .bind(&r.digest)
        .bind(child)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO commitment_tasks(commitment_id,task_id) VALUES($1,$2)")
            .bind(r.offer.commitment_id)
            .bind(child)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE peer_delegations SET child_id=$2,delegated_at=clock_timestamp() WHERE id=$1",
        )
        .bind(id)
        .bind(child)
        .execute(&mut *tx)
        .await?;
        set_state(&mut tx, lease.task_id, "waiting").await?;
        release(&mut tx, lease).await?;
        log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            "peer.assigned",
            json!({"id":id}),
        )
        .await?;
        log(
            &mut tx,
            ctx.agent,
            Some(child),
            "peer.received",
            json!({"id":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(child)
    }

    /// The approved operation runs through the ordinary broker. No recipient
    /// model sees the worker's untrusted context or chooses extra actions.
    pub async fn peer_work(&self, lease: &Lease) -> Result<Option<PeerWork>, Error> {
        let mut tx = self.postgres().begin().await?;
        let Some(r) = child(&mut tx, lease).await? else {
            return Ok(None);
        };
        let ctx = context(&mut tx, lease).await?;
        if ctx.agent != r.recipient_principal {
            return Err(Error::Denied);
        }
        let prior: Option<(Uuid, String)> = sqlx::query_as(
            "SELECT a.id,a.outcome FROM attempts a
            JOIN proposals p ON p.id=a.proposal_id WHERE p.task_id=$1",
        )
        .bind(lease.task_id)
        .fetch_optional(&mut *tx)
        .await?;
        let next = match prior {
            Some((id, outcome)) if outcome == "verified" => PeerWork::Review(id),
            Some(_) => {
                return Err(Error::Conflict(
                    "the delegated operation was already attempted",
                ));
            }
            None => PeerWork::Propose(r.acceptance.ok_or(Error::Denied)?.0.effect),
        };
        tx.commit().await?;
        Ok(Some(next))
    }
}

pub(crate) async fn check_child_review(
    tx: &mut Tx<'_>,
    actor: &Human,
    task: Uuid,
) -> Result<(), Error> {
    let r: Rule = sqlx::query_as("SELECT * FROM peer_delegations WHERE child_id=$1 FOR SHARE")
        .bind(task)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
    check_review(tx, actor, task, &r, false).await
}

async fn check_review(
    tx: &mut Tx<'_>,
    actor: &Human,
    task: Uuid,
    r: &Rule,
    shared: bool,
) -> Result<(), Error> {
    authenticated(tx, actor).await?;
    if shared || actor.id == r.source_owner || !parties(tx, r, actor.id).await?.1 {
        return Err(Error::Denied);
    }
    let accept = r.acceptance.as_ref().ok_or(Error::Denied)?;
    authorized_grant(tx, r, accept).await?;
    authenticated(tx, actor).await?;
    let valid:bool=sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM task_outcomes o JOIN tasks t ON t.id=o.task_id AND t.revision=o.revision
         JOIN proposals p ON p.task_id=t.id AND p.state='verified' JOIN attempts a ON a.proposal_id=p.id
         JOIN receipts rc ON rc.attempt_id=a.id AND rc.verified
         WHERE t.id=$1 AND t.seat_id=$2 AND t.requester_id=$3 AND t.parent_id=$4 AND o.proposed_by=$5
           AND o.evidence=ARRAY[a.id] AND a.seat_id=t.seat_id AND a.outcome='verified' AND p.effect=$6)"
    ).bind(task).bind(r.destination).bind(r.source_principal).bind(r.task_id).bind(r.recipient_principal)
        .bind(Json(&accept.effect)).fetch_one(&mut **tx).await?;
    if !valid {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(crate) async fn review_child(
    tx: &mut Tx<'_>,
    actor: &Human,
    task: Uuid,
    shared: bool,
) -> Result<(), Error> {
    // Wait for the parent before checking the return. Its owner can lose
    // the supporting source while an edit holds the task lock.
    let record: Option<Rule> = sqlx::query_as(
        "SELECT d.* FROM tasks parent JOIN peer_delegations d ON d.task_id=parent.id
         WHERE d.child_id=$1 FOR UPDATE OF parent,d",
    )
    .bind(task)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(r) = record else { return Ok(()) };
    check_review(tx, actor, task, &r, shared).await?;
    sqlx::query("UPDATE tasks SET state='queued',revision=revision+1,ready_at=clock_timestamp(),updated_at=clock_timestamp()
        WHERE id=$1 AND revision=$2 AND state='waiting' AND seat_id=$3 RETURNING id")
        .bind(r.task_id).bind(r.task_revision).bind(r.source_seat).fetch_optional(&mut **tx)
        .await?.ok_or(Error::Conflict("the source work changed"))?;
    sqlx::query("UPDATE peer_delegations SET verified_at=clock_timestamp() WHERE id=$1")
        .bind(r.id)
        .execute(&mut **tx)
        .await?;
    log(
        tx,
        actor.id,
        Some(r.task_id),
        "peer.reviewed",
        json!({"id":r.id}),
    )
    .await
}
