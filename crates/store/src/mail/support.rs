//! A reviewer pairs private mail with the latest scoped status observation.
//! A message never authorizes work, supplies an account identity or changes a task.
use super::*;
use crate::{
    jobs::{TaskLock, lock_task},
    live,
    work::recovery_sources_readable,
};
use openemployee_domain::{
    Effect,
    presets::jobs::{ZENDESK, ZENDESK_STATUS, zendesk_status_target},
};

const STALE: Error = Error::Conflict("ticket, message or review changed; reopen the evidence");
// A missing reply and one already in use must be indistinguishable. A
// reviewer of this ticket is not necessarily entitled to see another one.
const UNAVAILABLE: Error =
    Error::Conflict("This reply is unavailable for this ticket. Review the available replies.");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupportConfirmation {
    pub mail_task: Uuid,
    pub digest: String,
    pub checked_sender_and_case: bool,
    pub confirmed_fix: bool,
}

#[derive(FromRow)]
struct Status {
    id: Uuid,
    seat_id: Uuid,
    effect: Json<Effect>,
    evidence: Option<Value>,
    recorded_at: Option<DateTime<Utc>>,
    label: String,
    current: bool,
}

#[derive(FromRow)]
struct Message {
    task_id: Uuid,
    revision: i64,
    source_id: Uuid,
    received_at: DateTime<Utc>,
    label: String,
}

#[derive(FromRow)]
struct Confirmation {
    mail_task: Uuid,
    checked_at: DateTime<Utc>,
    digest: String,
}

// A later failed read supersedes a previously successful one. Never join
// unrelated tickets just because one worker or task has encountered both.
async fn latest(tx: &mut Tx<'_>, task: &TaskLock) -> Result<(Uuid, DateTime<Utc>, Value), Error> {
    let row = sqlx::query_as::<_, Status>(
        "SELECT a.id,a.seat_id,p.effect,r.evidence,r.recorded_at,c.label,
          (a.outcome='verified' AND p.state='verified' AND r.verified IS TRUE
           AND a.resource=p.effect#>>'{target,resource}'
           AND a.connection::text=p.effect#>>'{target,connection}'
           AND NOT EXISTS(SELECT 1 FROM attempts other JOIN proposals q ON q.id=other.proposal_id
               WHERE q.task_id=p.task_id AND q.effect->>'capability'=$2
                 AND (other.resource<>a.resource OR other.connection<>a.connection))) AS current
         FROM attempts a JOIN proposals p ON p.id=a.proposal_id
         JOIN connections c ON c.id=a.connection
         LEFT JOIN receipts r ON r.attempt_id=a.id
         WHERE p.task_id=$1 AND p.effect->>'capability'=$2
         ORDER BY a.started_at DESC,a.id DESC LIMIT 1",
    )
    .bind(task.id)
    .bind(ZENDESK_STATUS)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    let effect = &row.effect.0;
    let connection = effect.target.connection;
    let rules = controls(tx).await?;
    let source = format!("connection.{}", connection.simple());
    let grants = live::grants_for(tx, task.seat_id).await?;
    let now = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    if !row.current
        || row.seat_id != task.seat_id
        || !rules.allows_effect(ZENDESK_STATUS)
        || !rules.allows_source(&source)
        || !grants.iter().any(|g| g.matches(effect, now))
        || live::operation(tx, effect).await?.provider != ZENDESK
    {
        return Err(Error::NotFound);
    }
    let (organization, id) =
        zendesk_status_target(&effect.target.resource).ok_or(Error::NotFound)?;
    let proof = row.evidence.ok_or(STALE)?;
    let ticket = &proof["ticket"];
    let observed = row.recorded_at.ok_or(STALE)?;
    if ticket["id"].as_u64() != Some(id)
        || ticket["organization_id"].as_u64() != Some(organization)
        || !matches!(
            ticket["status"].as_str(),
            Some("new" | "open" | "pending" | "hold" | "solved" | "closed")
        )
        || !ticket["updated_at"]
            .as_str()
            .is_some_and(|v| DateTime::parse_from_rfc3339(v).is_ok())
    {
        return Err(STALE);
    }
    Ok((
        row.id,
        observed,
        json!({"connection":connection,"label":row.label,
        "organization":organization.to_string(),"number":id.to_string(),"status":ticket["status"],
        "updated_at":ticket["updated_at"],"observed_at":observed,"attempt":row.id}),
    ))
}

impl Store {
    /// Only a current reviewer can see either part of a proposed match. Do
    /// not feed the linked mail to another task, model, reply route or feed.
    pub async fn support_review(
        &self,
        actor: &Human,
        case: Uuid,
        before: Option<Uuid>,
        check: Option<SupportConfirmation>,
    ) -> Result<Value, Error> {
        let mut tx = self
            .pool
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        let admin = current_human(&mut tx, actor).await? == "admin";
        let task = lock_task(&mut tx, case).await?;
        if !admin
            && sqlx::query_scalar::<_, Uuid>(
                "SELECT principal_id FROM memberships WHERE team_id=$1 AND principal_id=$2
             AND role IN ('owner','reviewer') FOR SHARE",
            )
            .bind(task.team_id)
            .bind(actor.id())
            .fetch_optional(&mut *tx)
            .await?
            .is_none()
        {
            return Err(Error::NotFound);
        }
        if !matches!(task.state.as_str(), "waiting" | "queued")
            || !recovery_sources_readable(&mut tx, case, task.seat_id, actor.id()).await?
            || !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM seats s
                JOIN principals a ON a.id=s.principal_id JOIN role_versions r ON s.role=r.role AND s.role_digest=r.digest
                WHERE s.id=$1 AND a.enabled AND NOT s.paused AND NOT s.release_pending
                AND r.pack->'capabilities' ? $2) AND task_knowledge_current($3)")
            .bind(task.seat_id)
            .bind(ZENDESK_STATUS)
            .bind(case)
            .fetch_one(&mut *tx)
            .await?
        {
            return Err(Error::NotFound);
        }
        let (attempt, observed, ticket) = latest(&mut tx, &task).await?;
        let linked = sqlx::query_as::<_, Confirmation>(
            "SELECT mail_task,checked_at,digest FROM support_confirmations
             WHERE case_task=$1 AND status_attempt=$2 FOR SHARE",
        )
        .bind(case)
        .bind(attempt)
        .fetch_optional(&mut *tx)
        .await?;
        let requested = check.as_ref().map(|c| c.mail_task);
        if let Some(request) = &check
            && (!request.checked_sender_and_case
                || !request.confirmed_fix
                || before.is_some()
                || linked
                    .as_ref()
                    .is_some_and(|l| l.mail_task != request.mail_task))
        {
            return Err(STALE);
        }
        let selected = linked.as_ref().map(|link| link.mail_task).or(requested);
        let rows = sqlx::query_as::<_, Message>(
            "SELECT m.task_id,t.revision,m.source_id,m.received_at,c.label
             FROM mail_items m JOIN tasks t ON t.id=m.task_id
             JOIN mail_sources s ON s.id=m.source_id AND s.connection_id=m.connection_id
             JOIN connections c ON c.id=m.connection_id
             WHERE s.seat_id=$1 AND t.seat_id=$1 AND t.id<>$2
               AND m.received_at BETWEEN (SELECT created_at FROM tasks WHERE id=$2) AND $3
               AND ($4::uuid IS NULL OR m.task_id=$4)
               AND ($5::uuid IS NULL OR (m.received_at,m.task_id)<(
                  SELECT b.received_at,b.task_id FROM mail_items b JOIN mail_sources bm ON bm.id=b.source_id
                  WHERE b.task_id=$5 AND bm.seat_id=$1))
               AND NOT EXISTS(SELECT 1 FROM support_confirmations h WHERE h.mail_task=m.task_id AND h.case_task<>$2)
             ORDER BY m.received_at DESC,m.task_id DESC LIMIT 2 FOR SHARE OF m,t,s,c")
            .bind(task.seat_id).bind(case).bind(observed).bind(selected).bind(before).fetch_all(&mut *tx).await?;
        let mut result = json!({"case_task":case,"revision":task.revision,"ticket":ticket,"message":null,
            "older":rows.len()>1,"checked_at":null,"digest":null});
        let Some(message) = rows.into_iter().next() else {
            if requested.is_some() {
                return Err(UNAVAILABLE);
            }
            if selected.is_some() {
                return Err(STALE);
            }
            log(
                &mut tx,
                actor.id(),
                Some(case),
                "support.status_inspected",
                json!({"attempt":attempt}),
            )
            .await?;
            tx.commit().await?;
            return Ok(result);
        };
        if !recovery_sources_readable(&mut tx, message.task_id, task.seat_id, actor.id()).await?
            || !sqlx::query_scalar::<_, bool>("SELECT task_knowledge_current($1)")
                .bind(message.task_id)
                .fetch_one(&mut *tx)
                .await?
        {
            return Err(Error::NotFound);
        }
        let Some(ReviewedMessage {
            connection,
            body,
            rules_revision,
            redacted,
        }) = inspect(&mut tx, actor, message.task_id, task.seat_id).await?
        else {
            tx.commit().await?;
            return Err(Error::Conflict("A source rule blocks this message."));
        };
        let digest = sha256(&canonical_json(&json!([
            "support-check.v1",
            case,
            task.seat_id,
            task.revision,
            &ticket,
            message.task_id,
            message.revision,
            message.source_id,
            connection,
            message.received_at,
            &message.label,
            rules_revision,
            &body
        ])));
        let usable = ["excerpt", "unverified_sender"].iter().all(|field| {
            body[field]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty())
        }) && !redacted;
        result["message"] = json!({"task_id":message.task_id,"mailbox":message.label,
             "received_at":message.received_at,"subject":body["subject"],
             "unverified_sender":body["unverified_sender"],"excerpt":body["excerpt"]});
        if usable {
            result["digest"] = json!(&digest);
        }
        current_human(&mut tx, actor).await?;
        if let Some(input) = check.as_ref()
            && (!usable || digest != input.digest)
        {
            return Err(STALE);
        }
        if let Some(saved) = linked.filter(|saved| saved.digest == digest && usable) {
            result["checked_at"] = json!(saved.checked_at);
        } else if check.is_some() {
            let at = sqlx::query_scalar::<_, DateTime<Utc>>(
                "INSERT INTO support_confirmations(mail_task,case_task,status_attempt,checked_by,digest)
                 VALUES ($1,$2,$3,$4,$5)
                 ON CONFLICT (mail_task) DO UPDATE SET status_attempt=excluded.status_attempt,
                    checked_by=excluded.checked_by,digest=excluded.digest,checked_at=clock_timestamp()
                 WHERE support_confirmations.case_task=excluded.case_task RETURNING checked_at")
                .bind(message.task_id).bind(case).bind(attempt).bind(actor.id()).bind(&digest)
                .fetch_optional(&mut *tx).await?.ok_or(UNAVAILABLE)?;
            result["checked_at"] = json!(at);
            result["older"] = json!(false);
            log(
                &mut tx,
                actor.id(),
                Some(case),
                "support.confirmation_checked",
                json!({"attempt":attempt,"mail_task":message.task_id,"digest":digest}),
            )
            .await?;
        }
        log(
            &mut tx,
            actor.id(),
            Some(case),
            "support.status_inspected",
            json!({"attempt":attempt}),
        )
        .await?;
        // The confirmation or its history writes can wait past session expiry.
        current_human(&mut tx, actor).await?;
        tx.commit().await?;
        Ok(result)
    }
}
