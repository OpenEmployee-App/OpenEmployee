//! One human-reviewed offer of a written update, never a free-text speech queue.
use super::{Attendance, current, lock_task, manage};
use crate::{
    Error, Human, Store,
    work::{Tx, current_human, log},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

pub const WORDS: &str = "I will prepare a written update within 24 hours.";
const OUTCOME: &str = "Prepare a written meeting update for review";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    pub seat_id: Uuid,
    pub task_revision: i64,
    pub role_digest: String,
    pub origin: String,
    pub room: String,
    pub recipient: String,
    pub words: String,
}

#[derive(Serialize, FromRow)]
pub struct Promise {
    pub visit_id: Uuid,
    pub room: String,
    pub origin: String,
    pub commitment_id: Uuid,
    pub follow_up: Uuid,
    pub recipient: String,
    pub words: String,
    pub due_at: DateTime<Utc>,
    pub status: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fulfilled: bool,
}

#[derive(Serialize, FromRow)]
pub struct Speech {
    pub recipient: String,
    pub words: String,
}

fn identity(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"@._:-".contains(&c))
}

// Revalidate on claim, each pulse, and before the one-shot release. Never
// silently downgrade a promised visit into an unrestricted introduction.
pub(super) async fn plan(
    tx: &mut Tx<'_>,
    id: Uuid,
    allowed: bool,
) -> Result<Option<Speech>, Error> {
    let promise: Option<(String, String, bool)> = sqlx::query_as(
        "SELECT m.recipient,m.words,
            v.listen AND v.speak AND v.task_id=m.task_id AND c.seat_id=v.seat_id
            AND c.state='planned' AND c.revision=1 AND c.due_at>clock_timestamp()
            AND t.seat_id=v.seat_id AND t.parent_id=m.task_id AND t.revision=1 AND t.state='queued'
            AND (a.kind='admin' OR s.company_requests OR seat_request_granted(s.id,v.approved_by))
            AND r.pack->'capabilities' ? 'meeting.promise'
            AND task_knowledge_current(t.id) AND task_knowledge_readable(t.id,v.approved_by)
         FROM meeting_promises m JOIN meeting_visits v ON v.id=m.visit_id
         JOIN seats s ON s.id=v.seat_id JOIN principals a ON a.id=v.approved_by
         JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
         JOIN commitments c ON c.id=m.commitment_id JOIN tasks t ON t.id=m.follow_up
         WHERE m.visit_id=$1 FOR SHARE OF c,t",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    match promise {
        None => Ok(None),
        Some((recipient, words, true)) if allowed && words == WORDS && identity(&recipient) => {
            Ok(Some(Speech { recipient, words }))
        }
        Some(_) => Err(Error::Denied),
    }
}

// This approval belongs to the same human and session as the visit.
// Being able to manage attendance does not by itself allow assigning work.
pub(super) async fn eligible(tx: &mut Tx<'_>, actor: &Human, id: Uuid) -> Result<bool, Error> {
    let kind = current_human(tx, actor).await?;
    if !crate::live::controls(tx)
        .await?
        .allows_effect("meeting.promise")
    {
        return Ok(false);
    }
    Ok(sqlx::query_scalar("SELECT EXISTS(
        SELECT FROM meeting_visits v JOIN seats s ON s.id=v.seat_id
        JOIN role_versions r ON r.role=s.role AND r.digest=v.role_digest
        WHERE v.id=$1 AND v.listen AND v.speak AND v.approved_by=$2 AND v.approving_session=$3
        AND v.started_at IS NULL AND v.revoked_at IS NULL AND v.ended_at IS NULL
        AND v.expires_at>clock_timestamp() AND r.pack->'capabilities' ? 'meeting.promise'
        AND ($4='admin' OR s.company_requests OR seat_request_granted(s.id,$2))
        AND NOT EXISTS(SELECT FROM meeting_promises p WHERE p.task_id=v.task_id OR p.follow_up=v.task_id)
        AND NOT EXISTS(SELECT FROM meeting_followups f WHERE f.task_id=v.task_id OR f.follow_up=v.task_id)
        AND NOT EXISTS(SELECT FROM meeting_promises p JOIN commitments c ON c.id=p.commitment_id
            WHERE c.seat_id=s.id AND c.state IN ('planned','communicated'))
        AND NOT EXISTS(SELECT FROM current_queue_members m WHERE m.seat_id=s.id AND m.max_open<=
           (SELECT count(*) FROM tasks t WHERE t.seat_id=s.id AND t.state NOT IN ('done','closed','canceled'))))")
        .bind(id).bind(actor.id()).bind(actor.session).bind(kind).fetch_one(&mut **tx).await?)
}

pub(super) async fn summary(
    tx: &mut Tx<'_>,
    task: Uuid,
    visit: Option<&Attendance>,
    actor: &Human,
) -> Result<Option<Promise>, Error> {
    // A verified read advances the task revision, but does not replace
    // the promise. Only a current visit can still authorize speech.
    let approved = visit
        .filter(|v| matches!(v.status.as_str(), "active" | "pending"))
        .map(|v| v.id);
    let row: Option<Promise> = sqlx::query_as(
        "SELECT m.visit_id,v.room,v.origin,m.commitment_id,m.follow_up,m.recipient,m.words,c.due_at,
        c.state='fulfilled' AS fulfilled,
        CASE WHEN m.submitted_at IS NOT NULL THEN 'submitted'
            WHEN m.attempted_at IS NOT NULL THEN 'uncertain'
            WHEN m.visit_id=$2 THEN 'approved' ELSE 'held' END AS status
        FROM meeting_promises m JOIN commitments c ON c.id=m.commitment_id
        JOIN meeting_visits v ON v.id=m.visit_id AND v.task_id=m.task_id
        JOIN tasks t ON t.id=m.task_id AND t.seat_id=v.seat_id
        JOIN seats s ON s.id=t.seat_id AND s.principal_id=v.principal_id AND s.team_id=v.team_id
        JOIN tasks child ON child.id=m.follow_up AND child.parent_id=t.id
        JOIN seats assigned ON assigned.id=child.seat_id
        WHERE m.task_id=$1 AND c.seat_id=v.seat_id AND task_knowledge_readable(m.follow_up,$3)
          AND (assigned.team_id=s.team_id OR EXISTS(SELECT FROM principals p WHERE p.id=$3 AND p.kind='admin')
               OR EXISTS(SELECT FROM memberships a WHERE a.principal_id=$3
                   AND a.team_id=assigned.team_id AND a.role IN ('owner','reviewer')))",
    )
    .bind(task)
    .bind(approved)
    .bind(actor.id())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row)
}

impl Store {
    /// Commit uncertainty before returning permission to release any speech.
    pub async fn dispatch_meeting_promise(
        &self,
        id: Uuid,
        recipient: &str,
        room_sid: &str,
        participant_sid: &str,
    ) -> Result<(), Error> {
        if !identity(room_sid)
            || !room_sid.starts_with("RM_")
            || !identity(participant_sid)
            || !participant_sid.starts_with("PA_")
        {
            return Err(Error::Invalid("meeting witness"));
        }
        let mut tx = self.pool.begin().await?;
        let visit = current(&mut tx, id, true).await?;
        if !visit
            .speech
            .is_some_and(|speech| speech.recipient == recipient)
        {
            return Err(Error::Denied);
        }
        let commitment:Uuid=sqlx::query_scalar(
            "UPDATE meeting_promises SET attempted_at=clock_timestamp(),room_sid=$3,participant_sid=$4
             WHERE visit_id=$1 AND recipient=$2 AND attempted_at IS NULL AND $5>clock_timestamp()
             RETURNING commitment_id")
            .bind(id).bind(recipient).bind(room_sid).bind(participant_sid).bind(visit.expires_at)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("meeting promise already attempted or expired"))?;
        log(
            &mut tx,
            visit.principal_id,
            Some(visit.task_id),
            "meeting.promise_attempted",
            json!({"visit":id,"commitment":commitment}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// A local frame receipt never marks the business outcome fulfilled.
    pub async fn meeting_promise_submitted(&self, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let visit = current(&mut tx, id, true).await?;
        let commitment:Uuid=sqlx::query_scalar(
            "UPDATE meeting_promises SET submitted_at=clock_timestamp()
             WHERE visit_id=$1 AND attempted_at IS NOT NULL AND submitted_at IS NULL RETURNING commitment_id")
            .bind(id).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        log(
            &mut tx,
            visit.principal_id,
            Some(visit.task_id),
            "meeting.promise_submitted",
            json!({"visit":id,"commitment":commitment}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn approve_meeting_promise(
        &self,
        actor: &Human,
        task: Uuid,
        id: Uuid,
        scope: Approval,
    ) -> Result<Promise, Error> {
        if scope.words != WORDS || !identity(&scope.recipient) {
            return Err(Error::Invalid("meeting promise scope"));
        }
        let mut tx = self.pool.begin().await?;
        let item = lock_task(&mut tx, task).await?;
        manage(&mut tx, actor, item.team_id).await?;
        if item.seat_id != scope.seat_id || item.revision != scope.task_revision {
            return Err(Error::Conflict("review the current assignment"));
        }
        if !crate::task_evidence::readable(&mut tx,task,actor.id()).await? ||
            !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM meeting_visits
                WHERE id=$1 AND task_id=$2 AND role_digest=$3 AND approved_by=$4 AND approving_session=$5)")
                .bind(id).bind(task).bind(&scope.role_digest).bind(actor.id()).bind(actor.session)
                .fetch_one(&mut *tx).await? {
            return Err(Error::NotFound);
        }
        let visit = current(&mut tx, id, false).await?;
        if visit.origin != scope.origin
            || visit.room != scope.room
            || scope.recipient == format!("oe-{}", visit.principal_id)
            || !eligible(&mut tx, actor, id).await?
        {
            return Err(Error::Denied);
        }
        let (commitment_id, child, due_at) = assign(&mut tx, actor, item.seat_id, task).await?;
        sqlx::query(
            "INSERT INTO meeting_promises(visit_id,task_id,commitment_id,follow_up,recipient,words)
            VALUES($1,$2,$3,$4,$5,$6)",
        )
        .bind(id)
        .bind(task)
        .bind(commitment_id)
        .bind(child)
        .bind(&scope.recipient)
        .bind(WORDS)
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            actor.id(),
            Some(task),
            "commitment.recorded",
            json!({"id":commitment_id,"due_at":due_at,"visit":id,"follow_up":child}),
        )
        .await?;
        current(&mut tx, id, false).await?;
        tx.commit().await?;
        Ok(Promise {
            visit_id: id,
            room: visit.room,
            origin: visit.origin,
            commitment_id,
            follow_up: child,
            recipient: scope.recipient,
            words: WORDS.into(),
            due_at,
            status: "approved".into(),
            fulfilled: false,
        })
    }
}

// Shared by pre-approved spoken promises and post-visit decisions. Never
// copy a transcript or grant its authority to the follow-up.
pub(super) async fn assign(
    tx: &mut Tx<'_>,
    actor: &Human,
    seat: Uuid,
    task: Uuid,
) -> Result<(Uuid, Uuid, DateTime<Utc>), Error> {
    let commitment_id = Uuid::new_v4();
    let due_at: DateTime<Utc> = sqlx::query_scalar(
        "INSERT INTO commitments(id,seat_id,created_by,outcome,due_at)
             VALUES ($1,$2,$3,$4,clock_timestamp()+interval '24 hours') RETURNING due_at",
    )
    .bind(commitment_id)
    .bind(seat)
    .bind(actor.id())
    .bind(OUTCOME)
    .fetch_one(&mut **tx)
    .await?;
    let (child,created)=Store::submit_in(tx,actor,seat,OUTCOME,
            json!({"request":"Prepare a written meeting update for the owner to review. Do not send it.",
                "due_at":due_at,"commitment_id":commitment_id}),
            &format!("meeting.{}",commitment_id.simple())).await?;
    if !created {
        return Err(Error::Conflict("meeting follow-up already assigned"));
    }
    sqlx::query("UPDATE tasks SET parent_id=$2 WHERE id=$1")
        .bind(child.id)
        .bind(task)
        .execute(&mut **tx)
        .await?;
    sqlx::query("INSERT INTO commitment_tasks VALUES($1,$2),($1,$3)")
        .bind(commitment_id)
        .bind(task)
        .bind(child.id)
        .execute(&mut **tx)
        .await?;
    Ok((commitment_id, child.id, due_at))
}
