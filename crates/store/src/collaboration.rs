use openemployee_domain::{canonical_json, sha256, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

use crate::{
    Error, Human, Store, TaskView,
    jobs::{fence, lock_task, pending, text_ok},
    work::{Tx, can_review, current_human, log},
};

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handoff {
    pub revision: i64,
    pub destination: Uuid,
    pub title: String,
    pub shared_context: Value,
    pub commitment_id: Option<Uuid>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackScope {
    Task,
    Personal,
}

impl FeedbackScope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Personal => "personal",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Correction {
    pub revision: i64,
    pub scope: FeedbackScope,
    pub note: String,
}

#[derive(FromRow, Serialize)]
pub struct Feedback {
    pub id: Uuid,
    pub task_id: Uuid,
    pub author_id: Uuid,
    pub scope: String,
    pub note: String,
}

pub(crate) async fn unresolved(tx: &mut Tx<'_>, task: Uuid) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM proposals p JOIN attempts a ON a.proposal_id=p.id
        WHERE p.task_id=$1 AND a.outcome IN ('dispatching','uncertain'))
        OR EXISTS(SELECT 1 FROM workspace_code_jobs WHERE task_id=$1 AND state IN ('running','uncertain'))",
    )
    .bind(task)
    .fetch_one(&mut **tx)
    .await?)
}

/// The source task is already locked. Serialize the decision with dispatch
/// on existing children, then check again after any lock wait.
pub(crate) async fn unresolved_family(tx: &mut Tx<'_>, source: Uuid) -> Result<bool, Error> {
    sqlx::query("SELECT id FROM tasks WHERE parent_id=$1 ORDER BY id FOR UPDATE")
        .bind(source)
        .execute(&mut **tx)
        .await?;
    family_awaits_receipt(tx, source).await
}

/// The desk only needs a read-only availability hint, never a child's details.
pub(crate) async fn family_awaits_receipt(tx: &mut Tx<'_>, source: Uuid) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "WITH family AS (SELECT id,state FROM tasks WHERE id=$1 OR parent_id=$1)
         SELECT EXISTS(SELECT FROM family WHERE state='needs_reconciliation')
          OR EXISTS(SELECT FROM family f JOIN proposals p ON p.task_id=f.id
                JOIN attempts a ON a.proposal_id=p.id WHERE a.outcome IN ('dispatching','uncertain'))
          OR EXISTS(SELECT FROM family f JOIN workspace_code_jobs j ON j.task_id=f.id
                WHERE j.state IN ('running','uncertain'))",
    )
    .bind(source)
    .fetch_one(&mut **tx)
    .await?)
}

async fn may_requeue(tx: &mut Tx<'_>, task: Uuid) -> Result<(), Error> {
    if crate::live::report_retry::restricted(tx, task).await? {
        return Err(Error::Conflict(
            "retry only the report or request a follow-up",
        ));
    }
    // A retry increments the revision, ending the exact consent and clearing
    // any draft. Don't replace it with a request the worker cannot execute.
    if sqlx::query_scalar::<_, bool>("SELECT input ? 'personal_research' FROM tasks WHERE id=$1")
        .bind(task)
        .fetch_one(&mut **tx)
        .await?
    {
        return Err(Error::Conflict("submit a new request for a private review"));
    }
    crate::peer_delegation::require_unbound(tx, task).await
}

pub(crate) async fn feedback_for(tx: &mut Tx<'_>, task: Uuid) -> Result<Vec<Feedback>, Error> {
    Ok(sqlx::query_as("SELECT f.id,f.task_id,f.author_id,f.scope,f.note
        FROM task_feedback f JOIN principals a ON a.id=f.author_id
        JOIN tasks t ON t.id=$1 JOIN seats s ON s.id=t.seat_id
        WHERE f.revoked_at IS NULL AND a.enabled
          AND (f.author_id=t.requester_id OR a.kind='admin' OR EXISTS(
            SELECT 1 FROM memberships m WHERE m.principal_id=f.author_id AND m.team_id=s.team_id AND m.role IN ('owner','reviewer')))
          AND (
          (f.task_id=$1 AND f.seat_id=t.seat_id) OR
          (f.scope='personal' AND f.seat_id=t.seat_id AND f.author_id=t.requester_id
            AND NOT EXISTS(SELECT 1 FROM task_knowledge_dependencies d WHERE d.task_id=f.task_id)))
        ORDER BY f.created_at DESC,f.id DESC LIMIT 16")
        .bind(task).fetch_all(&mut **tx).await?)
}

impl Store {
    pub async fn handoff(
        &self,
        human: &Human,
        source: Uuid,
        request: Handoff,
        key: &str,
    ) -> Result<TaskView, Error> {
        if !valid_id(key)
            || !text_ok(&request.title, 220)
            || !request.shared_context.is_object()
            || canonical_json(&request.shared_context).len() > 64_000
        {
            return Err(Error::Invalid("handoff"));
        }
        let digest = sha256(&canonical_json(&json!([
            source,
            request.revision,
            request.destination,
            request.title,
            request.shared_context,
            request.commitment_id
        ])));
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("handoff:{}:{key}", human.id))
            .execute(&mut *tx)
            .await?;
        let task = lock_task(&mut tx, source).await?;
        if !can_review(&mut tx, human.id, task.team_id).await?
            || !crate::task_evidence::readable(&mut tx, source, human.id).await?
            || !crate::live::reply_access(&mut tx, source, task.seat_id, true).await?
        {
            return Err(Error::Denied);
        }
        if let Some((existing,id))=sqlx::query_as::<_,(String,Uuid)>(
            "SELECT input_digest,task_id FROM intake WHERE provider='handoff' AND connection=$1 AND event_id=$2")
            .bind(human.id).bind(key).fetch_optional(&mut *tx).await? {
            if existing!=digest {return Err(Error::Conflict("idempotency key has different content"));}
            let child=sqlx::query_as("SELECT id,seat_id,title,state,revision,created_at,updated_at FROM tasks WHERE id=$1")
                .bind(id).fetch_one(&mut *tx).await?;
            tx.commit().await?;
            return Ok(child);
        }
        if task.revision != request.revision
            || !pending(&task.state)
            || request.destination == task.seat_id
        {
            return Err(Error::Conflict("handoff no longer matches the source task"));
        }
        crate::peer_delegation::require_unbound(&mut tx, source).await?;
        crate::task_evidence::validate(&mut tx, source).await?;
        let authorized: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM seats s
            JOIN principals p ON p.id=s.principal_id
            JOIN seats origin ON origin.id=$4 JOIN principals actor ON actor.id=origin.principal_id
            WHERE s.id=$1 AND p.enabled AND NOT s.paused AND NOT s.release_pending
            AND actor.enabled AND NOT origin.paused AND NOT origin.release_pending
            AND (s.mode='replay')=(origin.mode='replay')
            AND ($2='admin' OR s.company_requests OR seat_request_granted(s.id,$3)))",
        )
        .bind(request.destination)
        .bind(kind)
        .bind(human.id)
        .bind(task.seat_id)
        .fetch_one(&mut *tx)
        .await?;
        if !authorized {
            return Err(Error::Denied);
        }
        if unresolved_family(&mut tx, source).await? {
            return Err(Error::Conflict(
                "reconcile pending work before delegating again",
            ));
        }
        if let Some(commitment) = request.commitment_id {
            // A human takeover moves the task, not its promise. The original
            // owner's team must still control the promise and its exact link.
            sqlx::query(
                "SELECT c.id FROM commitments c
                 JOIN seats owner ON owner.id=c.seat_id
                 JOIN commitment_tasks ct ON ct.commitment_id=c.id
                 WHERE c.id=$1 AND owner.team_id=$2 AND ct.task_id=$3
                   AND c.state IN ('planned','communicated') FOR UPDATE OF c",
            )
            .bind(commitment)
            .bind(task.team_id)
            .bind(source)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Denied)?;
        }
        // Keep exact retries bound to the original revision. A takeover advances
        // the parent revision, but does not make an open assignment new work.
        // Check the current and original helper, and only promises shared with
        // the parent: the receiving team can make commitments of its own.
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM tasks child JOIN intake i ON i.task_id=child.id
                LEFT JOIN commitment_tasks ct ON ct.task_id=child.id AND ct.commitment_id IN
                    (SELECT commitment_id FROM commitment_tasks WHERE task_id=$1)
                WHERE child.parent_id=$1 AND i.provider='handoff'
                  AND (i.input_digest=$2 OR (
                      child.state NOT IN ('done','closed','canceled')
                      AND child.title=$4 AND child.input=$5
                      AND ct.commitment_id IS NOT DISTINCT FROM $6
                      AND (child.seat_id=$3 OR EXISTS(
                          SELECT 1 FROM history h WHERE h.task_id=$1 AND h.event='task.help_requested'
                          AND h.detail @> jsonb_build_object('child',child.id,'destination',$3::uuid)
                      )))))",
        )
        .bind(source)
        .bind(&digest)
        .bind(request.destination)
        .bind(&request.title)
        .bind(&request.shared_context)
        .bind(request.commitment_id)
        .fetch_one(&mut *tx)
        .await?
        {
            return Err(Error::Conflict(
                "this handoff already exists; track the original assignment",
            ));
        }
        let id = Uuid::new_v4();
        let child=sqlx::query_as("INSERT INTO tasks (id,seat_id,requester_id,title,input,state,parent_id)
            VALUES($1,$2,$3,$4,$5,'queued',$6) RETURNING id,seat_id,title,state,revision,created_at,updated_at")
            .bind(id).bind(request.destination).bind(human.id).bind(request.title).bind(request.shared_context)
            .bind(source).fetch_one(&mut *tx).await?;
        sqlx::query("INSERT INTO intake(provider,connection,event_id,input_digest,task_id) VALUES('handoff',$1,$2,$3,$4)")
            .bind(human.id).bind(key).bind(digest).bind(id).execute(&mut *tx).await?;
        if let Some(commitment) = request.commitment_id {
            sqlx::query("INSERT INTO commitment_tasks VALUES($1,$2)")
                .bind(commitment)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        log(
            &mut tx,
            human.id,
            Some(source),
            "task.help_requested",
            json!({"child":id,"destination":request.destination}),
        )
        .await?;
        log(
            &mut tx,
            human.id,
            Some(id),
            "task.assigned",
            json!({"handoff":true}),
        )
        .await?;
        tx.commit().await?;
        Ok(child)
    }

    pub async fn fulfill_commitment(
        &self,
        human: &Human,
        id: Uuid,
        revision: i64,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let (team, round): (Uuid, bool) = sqlx::query_as(
            "SELECT s.team_id,EXISTS(SELECT FROM team_rounds r WHERE r.commitment_id=c.id)
            FROM commitments c JOIN seats s ON s.id=c.seat_id
            WHERE c.id=$1 FOR UPDATE OF c",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        if !can_review(&mut tx, human.id, team).await? {
            return Err(Error::Denied);
        }
        // A saved promise ID is not continuing access to the roster. Check
        // the session after the lock wait and evaluate the same full-roster
        // evidence boundary as the desk in the settlement statement.
        if round {
            crate::rounds::reader(&mut tx, human).await?;
        }
        let completed = sqlx::query(concat!(
            include_str!("rounds/readable.sql"),
            "complete_rounds AS (
                SELECT r.id FROM readable_rounds r
                WHERE r.commitment_id=$2 AND r.team_id=$4 AND task_knowledge_current(r.task_id)
                  AND NOT EXISTS(SELECT FROM team_round_proof p
                                 WHERE p.round_id=r.id AND p.verified_at IS NULL)
            )
            UPDATE commitments c SET state='fulfilled',revision=revision+1
            WHERE c.id=$2 AND c.revision=$3 AND c.state IN ('planned','communicated')
            AND EXISTS(SELECT 1 FROM commitment_tasks WHERE commitment_id=c.id)
            AND NOT EXISTS(SELECT 1 FROM commitment_tasks ct JOIN tasks t ON t.id=ct.task_id
                WHERE ct.commitment_id=c.id AND t.state<>'done')
            AND NOT EXISTS(SELECT FROM meeting_followups mf WHERE mf.commitment_id=c.id
                AND NOT EXISTS(SELECT FROM meeting_verified_followups vf WHERE vf.commitment_id=c.id
                   AND task_knowledge_current(vf.follow_up) AND task_knowledge_readable(vf.follow_up,$1)))
            AND NOT EXISTS(SELECT FROM team_rounds ro WHERE ro.commitment_id=c.id
                AND NOT EXISTS(SELECT FROM complete_rounds ready WHERE ready.id=ro.id))"
        ))
        .bind(human.id)
        .bind(id)
        .bind(revision)
        .bind(team)
        .execute(&mut *tx)
        .await?;
        if completed.rows_affected() != 1 {
            return Err(Error::Conflict(
                "not every promised task has a verified outcome",
            ));
        }
        log(
            &mut tx,
            human.id,
            None,
            "commitment.fulfilled",
            json!({"id":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn correct(
        &self,
        human: &Human,
        task_id: Uuid,
        correction: Correction,
    ) -> Result<Uuid, Error> {
        if !text_ok(&correction.note, 4096) {
            return Err(Error::Invalid("correction"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let task = lock_task(&mut tx, task_id).await?;
        let requester = task.requester_id == human.id;
        let reviewer = can_review(&mut tx, human.id, task.team_id).await?;
        if !requester && (matches!(correction.scope, FeedbackScope::Personal) || !reviewer) {
            return Err(Error::Denied);
        }
        if task.revision != correction.revision || unresolved_family(&mut tx, task_id).await? {
            return Err(Error::Conflict("the task changed or needs reconciliation"));
        }
        // A reviewer can lose source access without the task revision changing.
        if task.state == "waiting"
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM research_briefs WHERE task_id=$1 AND revision=$2)",
            )
            .bind(task_id)
            .bind(task.revision)
            .fetch_one(&mut *tx)
            .await?
            && !crate::task_evidence::readable(&mut tx, task_id, human.id).await?
        {
            return Err(Error::Denied);
        }
        if pending(&task.state) {
            // A requester's note requeues work just like a revision. Only
            // an independent review right permits directing shared work.
            if !reviewer || matches!(correction.scope, FeedbackScope::Personal) {
                crate::jobs::requests::check_revision_access(&mut tx, human, &task).await?;
                crate::jobs::no_effect(&mut tx, task_id).await?;
            }
            may_requeue(&mut tx, task_id).await?;
        }
        let note_id = Uuid::new_v4();
        sqlx::query("INSERT INTO task_feedback(id,task_id,seat_id,author_id,scope,note) VALUES($1,$2,$3,$4,$5,$6)")
            .bind(note_id).bind(task_id).bind(task.seat_id).bind(human.id).bind(correction.scope.as_str())
            .bind(correction.note).execute(&mut *tx).await?;
        if pending(&task.state) {
            fence(&mut tx, &task).await?;
            sqlx::query(
                "UPDATE tasks SET state='queued',wake_on=NULL,ready_at=clock_timestamp(),
                updated_at=clock_timestamp(),revision=revision+1 WHERE id=$1",
            )
            .bind(task_id)
            .execute(&mut *tx)
            .await?;
            // Only corrections that return work to the queue preempt study.
            crate::study::interrupt(&mut tx, task.seat_id).await?;
        }
        log(
            &mut tx,
            human.id,
            Some(task_id),
            "task.corrected",
            json!({"feedback_id":note_id,"scope":correction.scope.as_str()}),
        )
        .await?;
        current_human(&mut tx, human).await?;
        if reviewer && !can_review(&mut tx, human.id, task.team_id).await? {
            return Err(Error::Denied);
        }
        tx.commit().await?;
        Ok(note_id)
    }

    pub async fn retry_held(&self, human: &Human, id: Uuid, revision: i64) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let task = lock_task(&mut tx, id).await?;
        if !can_review(&mut tx, human.id, task.team_id).await? {
            return Err(Error::Denied);
        }
        if task.revision != revision
            || task.state != "waiting"
            || unresolved_family(&mut tx, id).await?
        {
            return Err(Error::Conflict(
                "task is not eligible to resume at this revision",
            ));
        }
        may_requeue(&mut tx, id).await?;
        let mut retry = json!({"revision":revision});
        if let Some(issue) = crate::work::private_retry_issue(&mut tx, id, human.id).await? {
            retry["brief_issue"] = json!(issue.code());
        }
        fence(&mut tx, &task).await?;
        sqlx::query(
            "UPDATE tasks SET state='queued',wake_on=NULL,revision=revision+1,
            ready_at=clock_timestamp(),updated_at=clock_timestamp() WHERE id=$1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        crate::study::interrupt(&mut tx, task.seat_id).await?;
        log(&mut tx, human.id, Some(id), "task.retry_requested", retry).await?;
        current_human(&mut tx, human).await?;
        if !can_review(&mut tx, human.id, task.team_id).await? {
            return Err(Error::Denied);
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn revoke_feedback(&self, human: &Human, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let source: Uuid = sqlx::query_scalar("SELECT task_id FROM task_feedback WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        lock_task(&mut tx, source).await?;
        let changed = sqlx::query(
            "UPDATE task_feedback SET revoked_at=coalesce(revoked_at,clock_timestamp())
            WHERE id=$1 AND (author_id=$2 OR $3='admin')",
        )
        .bind(id)
        .bind(human.id)
        .bind(kind)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(Error::NotFound);
        }
        log(
            &mut tx,
            human.id,
            Some(source),
            "feedback.revoked",
            json!({"feedback_id":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
