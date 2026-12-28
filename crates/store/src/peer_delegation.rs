//! A human on each side approves the exact terms. A worker can spend the
//! resulting slot once, from its own current lease, without choosing a payload.
use crate::{
    Error, Human, Lease, Store,
    jobs::lock_task,
    work::{Tx, current_human, log},
};
use chrono::{DateTime, Utc};
use openemployee_domain::{
    Effect, Grant, RolePack, canonical_json, presets::Preset, sha256, valid_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

mod desk;
mod execution;
mod owners;
#[cfg(test)]
mod upgrade;
pub(crate) use desk::incoming_review_count;
pub use execution::PeerWork;
pub(crate) use execution::{
    approval, check_action, check_child_review, options, reconciliation, require_unbound,
    review_child,
};

const SEND: &str = "task.delegate";
const RECEIVE: &str = "task.receive";

#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub id: Uuid,
    pub revision: i64,
    pub commitment_id: Uuid,
    pub destination: Uuid,
    pub source_duty: String,
    pub recipient_duty: String,
    pub title: String,
    pub instruction: String,
    pub capability: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Acceptance {
    pub digest: String,
    pub effect: Effect,
    pub max_open_tasks: i32,
}

#[derive(FromRow)]
struct Rule {
    id: Uuid,
    task_id: Uuid,
    task_revision: i64,
    source_seat: Uuid,
    source_principal: Uuid,
    source_owner: Uuid,
    source_role: String,
    source_policy: i64,
    destination: Uuid,
    recipient_principal: Uuid,
    recipient_owner: Option<Uuid>,
    recipient_role: String,
    recipient_policy: i64,
    offer: Json<Offer>,
    expires_at: DateTime<Utc>,
    digest: String,
    acceptance: Option<Json<Acceptance>>,
    grant_id: Option<Uuid>,
    child_id: Option<Uuid>,
    verified_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
}

#[derive(FromRow)]
struct Seat {
    principal_id: Uuid,
    team_id: Uuid,
    role_digest: String,
    policy_revision: i64,
    pack: Json<RolePack>,
}

async fn seat(tx: &mut Tx<'_>, id: Uuid) -> Result<Seat, Error> {
    sqlx::query_as(
        "SELECT s.principal_id,s.team_id,s.role_digest,s.policy_revision,r.pack
        FROM seats s JOIN principals p ON p.id=s.principal_id AND p.enabled AND p.kind='agent'
        JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
        WHERE s.id=$1 AND s.mode IN ('supervised','autonomous') AND NOT s.paused
          AND NOT s.release_pending FOR SHARE OF s,p SKIP LOCKED",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)
}

pub(crate) async fn owner(tx: &mut Tx<'_>, id: Uuid, team: Uuid) -> Result<bool, Error> {
    Ok(sqlx::query(
        "SELECT 1 FROM principals p WHERE p.id=$1 AND p.enabled
        AND (p.kind='admin' OR (p.kind='employee' AND EXISTS(
            SELECT 1 FROM memberships WHERE team_id=$2 AND principal_id=p.id AND role='owner'
            FOR SHARE))) FOR SHARE OF p",
    )
    .bind(id)
    .bind(team)
    .fetch_optional(&mut **tx)
    .await?
    .is_some())
}

pub(crate) async fn authenticated(tx: &mut Tx<'_>, actor: &Human) -> Result<(), Error> {
    let kind = current_human(tx, actor).await?;
    // A temporary employee session issued by an administrator cannot provide
    // the second independent owner's approval.
    sqlx::query(
        "SELECT 1 FROM sessions WHERE session_id=$1 AND principal_id=$2
        AND ($3='admin' OR passkey_id IS NOT NULL OR proof_kind IN ('oidc','saml'))
        AND revoked_at IS NULL AND expires_at>clock_timestamp() FOR SHARE",
    )
    .bind(actor.session)
    .bind(actor.id)
    .bind(kind)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(())
}

fn plain(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.len() <= max
        && !value.chars().any(char::is_control)
}

fn permitted(seat: &Seat, duty: &str, capability: &str) -> bool {
    seat.pack.duties.iter().any(|d| d.id == duty)
        && seat.pack.capabilities.iter().any(|c| c == capability)
}

async fn rule(tx: &mut Tx<'_>, id: Uuid) -> Result<Rule, Error> {
    sqlx::query_as("SELECT * FROM peer_delegations WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)
}

async fn parties(tx: &mut Tx<'_>, r: &Rule, actor: Uuid) -> Result<(bool, bool), Error> {
    let teams: (Uuid, Uuid) =
        sqlx::query_as("SELECT s.team_id,d.team_id FROM seats s,seats d WHERE s.id=$1 AND d.id=$2")
            .bind(r.source_seat)
            .bind(r.destination)
            .fetch_one(&mut **tx)
            .await?;
    Ok((
        owner(tx, actor, teams.0).await?,
        owner(tx, actor, teams.1).await?,
    ))
}

async fn validate(tx: &mut Tx<'_>, r: &Rule) -> Result<(), Error> {
    let source = seat(tx, r.source_seat).await?;
    let recipient = seat(tx, r.destination).await?;
    if r.revoked_at.is_some()
        || r.verified_at.is_some()
        || r.source_principal != source.principal_id
        || r.source_role != source.role_digest
        || r.source_policy != source.policy_revision
        || r.recipient_principal != recipient.principal_id
        || r.recipient_role != recipient.role_digest
        || r.recipient_policy != recipient.policy_revision
        || !owner(tx, r.source_owner, source.team_id).await?
        || !permitted(&source, &r.offer.source_duty, SEND)
        || !permitted(&recipient, &r.offer.recipient_duty, RECEIVE)
        || !recipient.pack.capabilities.contains(&r.offer.capability)
    {
        return Err(Error::Denied);
    }
    if let Some(actor) = r.recipient_owner
        && !owner(tx, actor, recipient.team_id).await?
    {
        return Err(Error::Denied);
    }
    let allowed:bool=sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM peer_delegations d JOIN tasks t ON t.id=d.task_id
             JOIN commitments c ON c.id=d.commitment_id AND c.seat_id=d.source_seat
             JOIN commitment_tasks ct ON ct.commitment_id=c.id AND ct.task_id=d.task_id
             JOIN principals h ON h.id=t.requester_id AND h.enabled AND h.kind IN ('employee','admin')
             WHERE d.id=$1 AND d.revoked_at IS NULL AND d.expires_at>clock_timestamp()
               AND c.state IN ('planned','communicated') AND d.expires_at<=c.due_at
               AND t.revision=d.task_revision AND t.seat_id=d.source_seat AND t.parent_id IS NULL
               AND t.state IN ('queued','running','waiting') AND (d.child_id IS NULL OR t.state='waiting')
               AND EXISTS(SELECT 1 FROM intake i WHERE i.provider='direct' AND i.task_id=t.id AND i.connection=h.id)
               AND NOT EXISTS(SELECT 1 FROM task_delegations a WHERE a.task_id=t.id)
               AND NOT EXISTS(SELECT 1 FROM task_calculations a WHERE a.task_id=t.id)
               AND task_knowledge_current(t.id) AND task_knowledge_readable(t.id,d.source_owner))"
    ).bind(r.id).fetch_one(&mut **tx).await?;
    let controls = crate::live::controls(tx).await?;
    if !allowed
        || ![SEND, RECEIVE, &r.offer.capability]
            .into_iter()
            .all(|cap| controls.allows_effect(cap))
        || controls.require_review.contains(SEND)
        || controls.require_review.contains(RECEIVE)
        || !controls.allows_source("peer.assignment")
    {
        return Err(Error::Denied);
    }
    Ok(())
}

// Acceptance never reserves a queue slot. Only the actual assignment holds
// the receiving seat lock; desk and model previews are advisory.
async fn accepted_ready(tx: &mut Tx<'_>, r: &Rule) -> Result<(), Error> {
    let terms = r.acceptance.as_ref().ok_or(Error::Denied)?;
    authorized_grant(tx, r, terms).await?;
    if r.child_id.is_none()
        && !sqlx::query_scalar::<_, bool>(
            "SELECT count(*)<$2 FROM tasks WHERE seat_id=$1 AND state NOT IN ('done','closed','canceled')",
        )
        .bind(r.destination)
        .bind(i64::from(terms.max_open_tasks))
        .fetch_one(&mut **tx)
        .await?
    {
        return Err(Error::Conflict("no remaining capacity for this delegation"));
    }
    Ok(())
}

// A receiving grant can be locked by another operator. Check the sender's
// evidence, deadline and permissions on a fresh snapshot after that wait.
async fn authorized_grant(tx: &mut Tx<'_>, r: &Rule, accept: &Acceptance) -> Result<Uuid, Error> {
    let id = recipient_grant(tx, r, accept).await?;
    validate(tx, r).await?;
    Ok(id)
}

async fn recipient_grant(tx: &mut Tx<'_>, r: &Rule, accept: &Acceptance) -> Result<Uuid, Error> {
    let effect = &accept.effect;
    if accept.digest != r.digest
        || effect.capability != r.offer.capability
        || !(1..=16).contains(&accept.max_open_tasks)
    {
        return Err(Error::Denied);
    }
    let app = crate::live::operation(tx, effect).await?;
    if ![
        Preset::JiraCloud,
        Preset::JiraDataCenter,
        Preset::GithubIssues,
    ]
    .iter()
    .any(|preset| {
        preset.provider() == app.provider && preset.operations().contains(&app.operation.0)
    }) {
        return Err(Error::Denied);
    }
    let grants:Vec<(Uuid,Json<Grant>)>=sqlx::query_as(
        "SELECT g.id,g.grant_spec FROM grants g
         JOIN eligible_bindings b ON b.id=g.binding_id AND b.enabled AND b.grant_spec=g.grant_spec
         JOIN connections c ON c.id=b.connection_id AND c.enabled
         JOIN seats s ON s.id=g.seat_id AND b.team_id=s.team_id AND (c.team_id IS NULL OR c.team_id=s.team_id)
         WHERE g.seat_id=$1 AND g.revoked_at IS NULL AND c.id=$2 AND b.capability=$3
           AND ($4::uuid IS NULL OR g.id=$4) ORDER BY g.id FOR SHARE OF g,b,c"
    ).bind(r.destination).bind(effect.target.connection).bind(&effect.capability).bind(r.grant_id)
        .fetch_all(&mut **tx).await?;
    if !crate::live::controls(tx)
        .await?
        .allows_source(&format!("connection.{}", app.id.simple()))
    {
        return Err(Error::Denied);
    }
    let now = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    grants
        .into_iter()
        .find_map(|(id, g)| g.matches(effect, now).then_some(id))
        .ok_or(Error::Denied)
}
