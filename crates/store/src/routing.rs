//! Owner-approved distribution of new, plain-language requests. Routing has
//! no role in granting access to the source data or authorizing an effect.
use crate::{
    Error, Human, Store, TaskView,
    work::{Tx, current_human, log},
};
use openemployee_domain::{canonical_json, sha256, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Acquire, FromRow};
use uuid::Uuid;

mod relationship;
pub use relationship::{RelationshipView, RoutingEmployee, Transfer};

#[cfg(test)]
mod tests;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configure {
    pub expected_revision: i64,
    /// Zero removes this seat from automatic assignment.
    pub max_open: i32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Relationship {
    Customer,
    Project,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub kind: Relationship,
    pub code: String,
}

fn reference_digest(queue: Uuid, reference: Option<&Reference>) -> String {
    sha256(&canonical_json(&json!([queue, reference])))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub queue_id: Uuid,
    pub title: String,
    pub instructions: String,
    pub reference: Option<Reference>,
}

#[derive(FromRow)]
struct QueueSeat {
    team_id: Uuid,
    control_revision: i64,
    role: String,
    role_digest: String,
    mode: String,
}

// The queue and seat can both be busy. Hold the caller's authority only
// for the final decision, so someone can end a sign-in during either wait.
async fn confirm_requester(
    tx: &mut Tx<'_>,
    actor: &Human,
    team: Uuid,
    kind: &str,
) -> Result<(), Error> {
    if current_human(tx, actor).await? != kind {
        return Err(Error::Denied);
    }
    if kind != "admin" {
        sqlx::query("SELECT 1 FROM memberships WHERE team_id=$1 AND principal_id=$2 FOR SHARE")
            .bind(team)
            .bind(actor.id())
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::NotFound)?;
    }
    Ok(())
}

impl Store {
    pub async fn configure_routing(
        &self,
        actor: &Human,
        seat: Uuid,
        config: Configure,
    ) -> Result<(), Error> {
        if !(0..=100).contains(&config.max_open) {
            return Err(Error::Invalid("automatic assignment limit"));
        }
        let mut tx = self.postgres().begin().await?;
        let kind = current_human(&mut tx, actor).await?;
        let profile: QueueSeat = sqlx::query_as(
            "SELECT s.team_id,s.control_revision,s.role,s.role_digest,s.mode
             FROM seats s JOIN principals p ON p.id=s.principal_id
             WHERE s.id=$1 AND p.enabled AND s.mode<>'replay' FOR UPDATE OF s",
        )
        .bind(seat)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        // An owner's demotion must either precede this check or remove the
        // newly committed enrollment. Never leave a dormant approval behind.
        if kind != "admin" {
            sqlx::query("SELECT 1 FROM memberships WHERE team_id=$1 AND principal_id=$2 AND role='owner' FOR SHARE")
                .bind(profile.team_id).bind(actor.id()).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        }
        if config.expected_revision != profile.control_revision {
            return Err(Error::Conflict(
                "This employee changed. Refresh and review the queue settings.",
            ));
        }
        if config.max_open == 0 {
            sqlx::query("DELETE FROM queue_members WHERE seat_id=$1")
                .bind(seat)
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query(
                "INSERT INTO assignment_queues(id,team_id,role,role_digest,mode)
                 VALUES($1,$2,$3,$4,$5) ON CONFLICT(team_id,role,role_digest,mode) DO NOTHING",
            )
            .bind(Uuid::new_v4())
            .bind(profile.team_id)
            .bind(&profile.role)
            .bind(&profile.role_digest)
            .bind(&profile.mode)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO queue_members(seat_id,queue_id,enabled_by,max_open)
                 SELECT $1,id,$2,$3 FROM assignment_queues
                 WHERE team_id=$4 AND role=$5 AND role_digest=$6 AND mode=$7
                 ON CONFLICT(seat_id) DO UPDATE SET queue_id=excluded.queue_id,
                   enabled_by=excluded.enabled_by,max_open=excluded.max_open",
            )
            .bind(seat)
            .bind(actor.id())
            .bind(config.max_open)
            .bind(profile.team_id)
            .bind(&profile.role)
            .bind(&profile.role_digest)
            .bind(&profile.mode)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("UPDATE seats SET control_revision=control_revision+1 WHERE id=$1")
            .bind(seat)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            actor.id(),
            None,
            "seat.routing_changed",
            json!({"seat":seat,"max_open":config.max_open}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    // A direct request and a queue request must never spend the same key twice.
    pub(crate) async fn lock_intake(
        tx: &mut Tx<'_>,
        actor: &Human,
        key: &str,
    ) -> Result<(), Error> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("direct:{}:{key}", actor.id()))
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    pub async fn route_request(
        &self,
        actor: &Human,
        request: Request,
        key: &str,
    ) -> Result<TaskView, Error> {
        let Request {
            queue_id,
            title,
            instructions,
            reference,
        } = request;
        if !valid_id(key)
            || title.trim().is_empty()
            || title.len() > 220
            || instructions.trim().is_empty()
            || instructions.len() > 16_384
            || reference.as_ref().is_some_and(|v| !valid_id(&v.code))
        {
            return Err(Error::Invalid("queue request or reference"));
        }
        let mut tx = self
            .postgres()
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        Self::lock_intake(&mut tx, actor, key).await?;
        // Serialize decisions within a queue, not across the installation.
        // Eligibility here is provisional; recheck before returning even an
        // existing task or advice about the queue's remaining capacity.
        let (team, kind): (Uuid, String) = sqlx::query_as(
            "SELECT q.team_id,p.kind FROM assignment_queues q JOIN principals p ON p.id=$2
             WHERE q.id=$1 AND p.enabled AND (p.kind='admin' OR (p.kind='employee' AND EXISTS(
                SELECT 1 FROM memberships m WHERE m.team_id=q.team_id AND m.principal_id=p.id)))
             FOR NO KEY UPDATE OF q",
        )
        .bind(queue_id)
        .bind(actor.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let route = reference_digest(queue_id, reference.as_ref());
        let input = json!({"request":instructions});
        // Resolve retries before checking free slots. A lost reply must still
        // resolve after the last slot filled or the assignment was transferred.
        if let Some(previous) = sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT r.assigned_to FROM intake i LEFT JOIN routed_tasks r
             ON r.task_id=i.task_id AND r.queue_id=$3
             WHERE i.provider='direct' AND i.connection=$1 AND i.event_id=$2",
        )
        .bind(actor.id())
        .bind(key)
        .bind(queue_id)
        .fetch_optional(&mut *tx)
        .await?
        {
            if let Some(seat) = previous {
                sqlx::query("SELECT id FROM seats WHERE id=$1 FOR SHARE")
                    .bind(seat)
                    .fetch_one(&mut *tx)
                    .await?;
            }
            confirm_requester(&mut tx, actor, team, &kind).await?;
            let seat = previous.ok_or(Error::Conflict("idempotency key has different content"))?;
            let (task, _) = Self::submit_direct(
                &mut tx,
                actor,
                seat,
                &title,
                input,
                key,
                crate::work::Submission::Routed(&route),
            )
            .await?;
            tx.commit().await?;
            return Ok(task);
        }

        let reference_digest = reference.is_some().then_some(route.as_str());
        let mut skipped: Vec<Uuid> = Vec::new();
        let (seat, matched) = loop {
            let next: Option<(Uuid, bool)> = sqlx::query_as(
                "SELECT s.id,coalesce(a.seat_id=s.id,false) AS matched
                 FROM current_queue_members m JOIN seats s ON s.id=m.seat_id
                 LEFT JOIN queue_relationships a ON a.queue_id=m.queue_id AND a.reference_digest=$4
                 CROSS JOIN LATERAL (SELECT count(*) AS used FROM tasks t WHERE t.seat_id=s.id
                      AND t.state NOT IN ('done','canceled','closed')) capacity
                 WHERE m.queue_id=$1 AND NOT s.paused AND NOT s.release_pending
                      AND ($2='admin' OR s.company_requests OR seat_request_granted(s.id,$3))
                      AND capacity.used<m.max_open AND NOT (s.id=ANY($5))
                 ORDER BY matched DESC,capacity.used,s.id LIMIT 1 FOR UPDATE OF s",
            )
            .bind(queue_id)
            .bind(&kind)
            .bind(actor.id())
            .bind(reference_digest)
            .bind(&skipped)
            .fetch_optional(&mut *tx)
            .await?;
            let Some((seat, matched)) = next else {
                confirm_requester(&mut tx, actor, team, &kind).await?;
                // Do not use another employee's private eligibility or workload to
                // decide whether this requester should wait or choose another queue.
                let eligible: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM current_queue_members m JOIN seats s ON s.id=m.seat_id
                     WHERE m.queue_id=$1 AND ($2='admin' OR s.company_requests OR seat_request_granted(s.id,$3)))",
                )
                .bind(queue_id)
                .bind(&kind)
                .bind(actor.id())
                .fetch_one(&mut *tx)
                .await?;
                return Err(if eligible { NO_CAPACITY } else { NO_ELIGIBLE });
            };
            // A direct assignment, enrollment or grant can change while waiting
            // for the seat. Under its lock use a fresh snapshot and fall through
            // to another candidate if the first one can no longer take the task.
            // Membership changes can withdraw an enrollment. Lock in that
            // same order, releasing the identity locks before the next wait.
            let mut candidate = tx.begin().await?;
            confirm_requester(&mut candidate, actor, team, &kind).await?;
            let available = sqlx::query(
                "SELECT 1 FROM current_queue_members m JOIN seats s ON s.id=m.seat_id
                 JOIN queue_members enrollment ON enrollment.seat_id=m.seat_id
                 WHERE m.queue_id=$1 AND s.id=$2 AND NOT s.paused AND NOT s.release_pending
                  AND ($3='admin' OR s.company_requests OR seat_request_granted(s.id,$4))
                  AND (SELECT count(*) FROM tasks t WHERE t.seat_id=$2
                      AND t.state NOT IN ('done','canceled','closed'))<m.max_open
                 FOR SHARE OF enrollment",
            )
            .bind(queue_id)
            .bind(seat)
            .bind(&kind)
            .bind(actor.id())
            .fetch_optional(&mut *candidate)
            .await?;
            if available.is_some() {
                candidate.commit().await?;
                break (seat, matched);
            }
            candidate.rollback().await?;
            skipped.push(seat);
        };

        let (mut task, created) = Self::submit_direct(
            &mut tx,
            actor,
            seat,
            &title,
            input,
            key,
            crate::work::Submission::Routed(&route),
        )
        .await?;
        sqlx::query("INSERT INTO routed_tasks(task_id,queue_id,assigned_to) VALUES($1,$2,$3)")
            .bind(task.id)
            .bind(queue_id)
            .bind(seat)
            .execute(&mut *tx)
            .await?;
        if let Some(digest) = reference_digest {
            // Temporary overflow must not move the customer's primary seat.
            sqlx::query(
                "INSERT INTO queue_relationships(queue_id,reference_digest,seat_id)
                VALUES($1,$2,$3) ON CONFLICT(queue_id,reference_digest) DO NOTHING",
            )
            .bind(queue_id)
            .bind(digest)
            .bind(seat)
            .execute(&mut *tx)
            .await?;
        }
        log(&mut tx,actor.id(),Some(task.id),"task.routed",
            json!({"queue":queue_id,"seat":seat,"reason":if matched {"continuity"} else {"capacity"}})).await?;
        if created {
            crate::issue_publication::on_assignment(&mut tx, &mut task).await?;
        }
        tx.commit().await?;
        Ok(task)
    }
}

const NO_CAPACITY: Error = Error::Conflict(
    "No eligible employee has space in this queue. Try again later or choose an employee directly.",
);
const NO_ELIGIBLE: Error = Error::Conflict(
    "No employee in this queue can accept requests from you. Refresh the directory or ask your team owner.",
);
