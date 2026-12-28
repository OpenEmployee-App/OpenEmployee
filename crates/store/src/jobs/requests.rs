use super::{consequential, lock_task, pending, text_ok};
use crate::{
    Error, Human, Store, TaskView,
    collaboration::{family_awaits_receipt, unresolved_family},
    task_evidence::readable,
    work::{Submission, Tx, current_human, log},
};
use openemployee_domain::valid_id;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowUp {
    pub revision: i64,
    pub seat_id: Uuid,
    pub title: String,
    pub instructions: String,
    pub conflicting_evidence: bool,
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct RequestLink {
    pub task_id: Uuid,
    pub state: String,
    pub conflicting_evidence: bool,
    pub original: bool,
}

#[derive(Default, Debug, Deserialize, Serialize)]
pub struct RequestActions {
    pub edit: bool,
    pub cancel: bool,
    pub close: bool,
    pub follow_up: bool,
    pub links: Vec<RequestLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_before: Option<Uuid>,
}

#[derive(FromRow)]
struct Source {
    plain: bool,
    assignable: bool,
}

async fn source(
    tx: &mut Tx<'_>,
    actor: &Human,
    task: Uuid,
    seat: Uuid,
    revision: i64,
) -> Result<Option<Source>, Error> {
    Ok(sqlx::query_as(
        "SELECT coalesce(jsonb_typeof(t.input->'request')='string'
                    AND t.input - 'request' = '{}'::jsonb, false) AS plain,
                (p.enabled AND (h.kind='admin' OR s.company_requests
                    OR seat_request_granted(s.id,h.id))) AS assignable
         FROM tasks t JOIN seats s ON s.id=t.seat_id
         JOIN principals h ON h.id=t.requester_id JOIN principals p ON p.id=s.principal_id
         WHERE t.id=$1 AND t.requester_id=$2 AND t.seat_id=$3 AND t.revision=$4
           AND EXISTS(SELECT 1 FROM intake i WHERE i.task_id=t.id AND i.provider='direct'
                     AND i.connection=t.requester_id)",
    )
    .bind(task)
    .bind(actor.id())
    .bind(seat)
    .bind(revision)
    .fetch_optional(&mut **tx)
    .await?)
}

pub(crate) async fn check_revision_access(
    tx: &mut Tx<'_>,
    actor: &Human,
    task: &super::TaskLock,
) -> Result<(), Error> {
    // Revising requeues work. A withdrawn requester can still stop
    // their original request, but cannot give the employee a new one.
    if source(tx, actor, task.id, task.seat_id, task.revision)
        .await?
        .is_some_and(|s| !s.assignable)
    {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(crate) async fn available(
    tx: &mut Tx<'_>,
    actor: &Human,
    task: &TaskView,
    requester: Uuid,
    reviewer: bool,
) -> Result<Option<RequestActions>, Error> {
    let mut actions = RequestActions::default();
    let open = pending(&task.state);
    let settled = !family_awaits_receipt(tx, task.id).await?;
    actions.close = open && reviewer && settled;
    if requester == actor.id()
        && settled
        && let Some(source) = source(tx, actor, task.id, task.seat_id, task.revision).await?
    {
        let shared = open && consequential(tx, task.id).await?;
        actions.cancel = open && !shared;
        actions.edit = actions.cancel && source.plain && source.assignable;
        actions.follow_up =
            source.assignable && (shared || matches!(task.state.as_str(), "done" | "closed"));
    }
    (actions.links, actions.next_before) = links(tx, actor, task.id, None).await?;
    Ok((actions.edit
        || actions.cancel
        || actions.close
        || actions.follow_up
        || !actions.links.is_empty())
    .then_some(actions))
}

// Check the other task independently. The link is not a team membership or a
// knowledge grant. Never include the other task's title, note or payload.
async fn links(
    tx: &mut Tx<'_>,
    actor: &Human,
    task: Uuid,
    before: Option<Uuid>,
) -> Result<(Vec<RequestLink>, Option<Uuid>), Error> {
    let mut rows: Vec<RequestLink> = sqlx::query_as(
        "WITH related AS (
           SELECT original_id AS id, true AS original, conflicting_evidence, created_at
           FROM task_follow_ups WHERE task_id=$1 AND $3::uuid IS NULL
           UNION ALL
           SELECT task_id, false, conflicting_evidence, created_at
           FROM task_follow_ups WHERE original_id=$1
         ), visible AS NOT MATERIALIZED (
         SELECT t.id AS task_id,t.state,r.original,r.conflicting_evidence,r.created_at
         FROM related r JOIN tasks t ON t.id=r.id JOIN seats s ON t.seat_id=s.id
         WHERE (t.requester_id=$2 OR EXISTS(
             SELECT 1 FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=$2
             AND m.role IN ('owner','reviewer')
         ) OR EXISTS(SELECT 1 FROM principals p WHERE p.id=$2 AND p.kind='admin' AND p.enabled))
           AND task_knowledge_readable(t.id,$2)
         )
         SELECT task_id,state,original,conflicting_evidence FROM visible
         WHERE $3 IS NULL OR (created_at,task_id) < (
           SELECT created_at,task_id FROM visible WHERE task_id=$3 AND NOT original)
         ORDER BY original DESC,created_at DESC,task_id DESC LIMIT 7",
    )
    .bind(task)
    .bind(actor.id())
    .bind(before)
    .fetch_all(&mut **tx)
    .await?;
    let next = (rows.len() > 6).then(|| rows[5].task_id);
    rows.truncate(6);
    Ok((rows, next))
}

impl Store {
    pub async fn earlier_follow_ups(
        &self,
        actor: &Human,
        task: Uuid,
        before: Uuid,
    ) -> Result<(Vec<RequestLink>, Option<Uuid>), Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, actor).await?;
        let (requester, team): (Uuid, Uuid) = sqlx::query_as(
            "SELECT t.requester_id,s.team_id FROM tasks t JOIN seats s ON s.id=t.seat_id
             WHERE t.id=$1 FOR SHARE OF s,t",
        )
        .bind(task)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        if (actor.id() != requester && !crate::work::can_review(&mut tx, actor.id(), team).await?)
            || !readable(&mut tx, task, actor.id()).await?
        {
            return Err(Error::NotFound);
        }
        let page = links(&mut tx, actor, task, Some(before)).await?;
        if kind == "admin" {
            log(
                &mut tx,
                actor.id(),
                Some(task),
                "admin.task_inspected",
                json!({}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(page)
    }

    pub async fn follow_up(
        &self,
        actor: &Human,
        original: Uuid,
        request: FollowUp,
        key: &str,
    ) -> Result<TaskView, Error> {
        let FollowUp {
            revision,
            seat_id,
            title,
            instructions,
            conflicting_evidence,
        } = request;
        if !valid_id(key) || !text_ok(&title, 220) || !text_ok(&instructions, 16_384) {
            return Err(Error::Invalid("follow-up request"));
        }
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
            .execute(&mut *tx)
            .await?;
        current_human(&mut tx, actor).await?;
        // Match the lock order for a direct or routed submission using this key.
        Self::lock_intake(&mut tx, actor, key).await?;
        let task = lock_task(&mut tx, original).await?;
        if task.requester_id != actor.id() || !readable(&mut tx, original, actor.id()).await? {
            return Err(Error::NotFound);
        }
        if seat_id != task.seat_id {
            return Err(Error::Conflict("task or employee changed"));
        }
        if !source(&mut tx, actor, original, seat_id, task.revision)
            .await?
            .is_some_and(|s| s.assignable)
        {
            return Err(Error::Denied);
        }
        // The original may have closed after the follow-up committed but
        // before its response arrived. Only an existing, readable link can
        // skip fresh admission. submit_direct still matches the entire body.
        let previous: Option<Uuid> = sqlx::query_scalar(
            "SELECT f.task_id FROM intake i JOIN task_follow_ups f ON f.task_id=i.task_id
             WHERE i.provider='direct' AND i.connection=$1 AND i.event_id=$2
               AND f.original_id=$3 AND f.original_revision=$4 FOR SHARE OF i,f",
        )
        .bind(actor.id())
        .bind(key)
        .bind(original)
        .bind(revision)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(id) = previous {
            if !readable(&mut tx, id, actor.id()).await? {
                return Err(Error::NotFound);
            }
        } else {
            if revision != task.revision {
                return Err(Error::Conflict("task or employee changed"));
            }
            if unresolved_family(&mut tx, original).await?
                || !(matches!(task.state.as_str(), "done" | "closed")
                    || pending(&task.state) && consequential(&mut tx, original).await?)
            {
                return Err(Error::Conflict("this task is not ready for a follow-up"));
            }
        }
        let (created, fresh) = Self::submit_direct(
            &mut tx,
            actor,
            seat_id,
            &title,
            json!({"request":instructions}),
            key,
            Submission::FollowUp(original, revision, conflicting_evidence),
        )
        .await?;
        if fresh {
            sqlx::query(
                "INSERT INTO task_follow_ups(task_id,original_id,original_revision,conflicting_evidence)
                 VALUES($1,$2,$3,$4)",
            ).bind(created.id).bind(original).bind(revision).bind(conflicting_evidence)
                .execute(&mut *tx).await?;
            log(&mut tx, actor.id(), Some(original), "task.follow_up_requested",
                json!({"task_id":created.id,"revision":revision,"conflicting_evidence":conflicting_evidence})).await?;
        }
        tx.commit().await?;
        Ok(created)
    }
}
