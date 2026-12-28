//! Workspace controller evidence is independent of human sign-in.
use super::{
    Official, private_json, proof_audit, proof_term,
    reports::{self, Tx},
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use chrono::{DateTime, Duration, Utc};
use ed25519_dalek::{Signature, VerifyingKey};
use openemployee_domain::controls::{CompanyControls, WorkspaceProof};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Acquire, PgPool, types::Json as DbJson};
use uuid::Uuid;

#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, StatusCode>;
const INVALID: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;
const STALE: StatusCode = StatusCode::CONFLICT;
const DENIED: StatusCode = StatusCode::FORBIDDEN;

fn db(_: sqlx::Error) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

pub(super) async fn install(pool: &PgPool) -> std::result::Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:schema',0))")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("host_proof.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("proof_audit.sql"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

pub(super) fn routes() -> Router<Official> {
    Router::new()
        .route("/api/v1/enterprise/posture/hosts", get(list))
        .route("/api/v1/enterprise/posture/hosts/signals", post(observe))
        .route(
            "/api/v1/enterprise/posture/hosts/{host}/release",
            post(release),
        )
}

pub(crate) fn key(rules: &WorkspaceProof) -> Result<VerifyingKey> {
    let bytes = B64.decode(&rules.public_key).map_err(|_| INVALID)?;
    let key = VerifyingKey::from_bytes(bytes.as_slice().try_into().map_err(|_| INVALID)?)
        .map_err(|_| INVALID)?;
    if key.is_weak() {
        return Err(INVALID);
    }
    Ok(key)
}

async fn policy(tx: &mut Tx<'_>) -> Result<(i64, Option<WorkspaceProof>)> {
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended('oe:enterprise:policy',0))")
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    let latest: Option<(i64, DbJson<CompanyControls>)> = sqlx::query_as(
        "SELECT revision,rules FROM company_control_versions ORDER BY revision DESC LIMIT 1",
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?;
    Ok(latest.map_or((0, None), |(revision, rules)| {
        (revision, rules.0.workspace_proof)
    }))
}

async fn list(State(site): State<Official>, headers: HeaderMap) -> Result<impl IntoResponse> {
    let (mut tx, actor) = reports::begin(&site, &headers).await?;
    let (version, rules) = policy(&mut tx).await?;
    let term = proof_term(&site.licenses, &mut tx).await?;
    let names: Vec<_> = rules.iter().flat_map(|r| r.hosts.keys().cloned()).collect();
    let hosts:Vec<Value>=sqlx::query_scalar(
        "WITH controllers AS (
          SELECT h.name,h.provider,s.controller_id,s.revision,s.observed_at,s.valid_until,s.held,
             s.policy_revision=$2 AND s.verdict='compliant' AND s.valid_until>clock_timestamp()
               AND r.stream_epoch=s.epoch AND NOT r.review_required AS fresh,
             s.controller_id IS NOT NULL AND oe_live_host(h.name,s.backend_pid,s.backend_since) AS online
          FROM workspace_hosts h LEFT JOIN oe_host_sessions s ON h.name=s.host
          JOIN oe_audit_retention r ON r.singleton)
         SELECT jsonb_build_object('host',name,'backend',provider,'revision',coalesce(revision,0),
            'controller_id',CASE WHEN online THEN controller_id END,'observed_at',observed_at,
            'valid_until',valid_until,'state',CASE
              WHEN NOT $1 THEN 'unmanaged' WHEN NOT name=ANY($3) THEN 'unlisted'
              WHEN NOT online THEN 'offline' WHEN held THEN 'held' WHEN fresh THEN 'eligible'
              WHEN valid_until<=clock_timestamp() THEN 'stale' ELSE 'unknown' END,
            'can_release',coalesce(held AND fresh AND online AND name=ANY($3)
                AND EXISTS(SELECT FROM company_control_versions WHERE revision=$2 AND created_by<>$5)
                AND EXISTS(SELECT FROM sessions WHERE session_id=$4 AND passkey_id IS NOT NULL),false))
         FROM controllers ORDER BY name"
    ).bind(rules.is_some()).bind(version).bind(names).bind(actor.session).bind(actor.id)
        .fetch_all(&mut *tx).await.map_err(db)?;
    reports::finish(
        &site,
        tx,
        actor,
        "admin.workspace_hosts_inspected",
        json!({"count":hosts.len()}),
    )
    .await?;
    Ok(private_json(
        json!({"policy_revision":version,"organization":term.organization_id,
        "configured":rules.is_some(),"hosts":hosts}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Signal {
    organization: Uuid,
    provider: String,
    tenant: String,
    policy_revision: i64,
    machine_id: Uuid,
    image_sha256: String,
    backend: String,
    host: String,
    controller_id: Uuid,
    observed_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    verdict: String,
}

fn verify(rule: &WorkspaceProof, envelope: Envelope) -> Result<Signal> {
    let sig = Signature::from_slice(&B64.decode(envelope.signature).map_err(|_| DENIED)?)
        .map_err(|_| DENIED)?;
    let message = format!("openemployee-workspace-v1.{}", envelope.payload);
    key(rule)?
        .verify_strict(message.as_bytes(), &sig)
        .map_err(|_| DENIED)?;
    let raw = B64.decode(envelope.payload).map_err(|_| INVALID)?;
    let obs: Signal = serde_json::from_slice(&raw).map_err(|_| INVALID)?;
    let identity = rule.hosts.get(&obs.host).ok_or(DENIED)?;
    if rule.tenant != obs.tenant
        || rule.provider != obs.provider
        || identity.machine_id != obs.machine_id
        || identity.backend != obs.backend
    {
        return Err(DENIED);
    }
    if !matches!(
        obs.verdict.as_str(),
        "compliant" | "noncompliant" | "unknown" | "quarantined"
    ) || obs.expires_at <= obs.observed_at
        || obs.expires_at - obs.observed_at > Duration::minutes(5)
        || obs.image_sha256.len() != 64
        || !obs
            .image_sha256
            .bytes()
            .all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
    {
        return Err(INVALID);
    }
    Ok(obs)
}

async fn lock_host(tx: &mut Tx<'_>, host: &str) -> Result<()> {
    // Use the controller's order, including before changes to the proof.
    sqlx::query("SELECT name FROM workspace_hosts WHERE name=$1 FOR NO KEY UPDATE")
        .bind(host)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?
        .ok_or(STALE)?;
    sqlx::query("SELECT seat_id FROM workspaces WHERE host=$1 ORDER BY seat_id FOR UPDATE")
        .bind(host)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    Ok(())
}

async fn observe(State(site): State<Official>, Json(input): Json<Envelope>) -> Result<StatusCode> {
    let mut tx = site.core.postgres().begin().await.map_err(db)?;
    let (revision, rules) = policy(&mut tx).await?;
    let rules = rules.ok_or(STALE)?;
    let obs = verify(&rules, input)?;
    let term = proof_term(&site.licenses, &mut tx).await?;
    if obs.organization != term.organization_id || obs.policy_revision != revision {
        return Err(DENIED);
    }
    if obs.observed_at < term.valid_from {
        return Err(STALE);
    }
    lock_host(&mut tx, &obs.host).await?;
    // A correctly signed report of an unexpected image is evidence of drift.
    let verdict = if rules.hosts[&obs.host].image_sha256 != obs.image_sha256 {
        "quarantined"
    } else {
        obs.verdict.as_str()
    };
    let adverse = matches!(verdict, "quarantined" | "noncompliant");
    // A controller may not poll between expiry and renewal. Capture the
    // former deadline under the host lock before replacing the observation.
    let (held,lapsed,was_compliant):(bool,bool,bool)=sqlx::query_as(
        "WITH prior AS MATERIALIZED (SELECT valid_until,verdict FROM oe_host_sessions WHERE host=$1)
         UPDATE oe_host_sessions s SET revision=s.revision+1,verdict=$3,policy_revision=$4,
            epoch=r.stream_epoch,observed_at=$5,valid_until=least($6,$7),held=(s.held OR $8)
         FROM oe_audit_retention r, workspace_hosts h, prior
         WHERE s.host=$1 AND h.name=s.host AND h.provider=$9 AND s.controller_id=$2
           AND oe_live_host(s.host,s.backend_pid,s.backend_since)
           AND r.singleton AND NOT r.review_required AND s.registered_at<=$5
           AND $5<=clock_timestamp() AND $6::timestamptz>clock_timestamp() AND $7::timestamptz>clock_timestamp()
           AND (s.observed_at IS NULL OR s.observed_at<$5 OR
             (s.observed_at=$5 AND ((s.verdict='compliant' AND $3<>'compliant') OR (s.verdict='unknown' AND $8))))
         RETURNING s.held,coalesce(prior.valid_until<=clock_timestamp(),false),
            coalesce(prior.verdict='compliant',false)")
        .bind(&obs.host).bind(obs.controller_id).bind(verdict).bind(revision).bind(obs.observed_at)
        .bind(obs.expires_at).bind(term.valid_until).bind(adverse).bind(&obs.backend)
        .fetch_optional(&mut *tx).await.map_err(db)?.ok_or(STALE)?;
    if held || lapsed || verdict != "compliant" {
        sqlx::query("SELECT oe_fence_host($1)")
            .bind(&obs.host)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
    } else {
        // Shorter reports must also shorten existing visits. A positive
        // refresh can never extend an independently granted reservation.
        sqlx::query(
            "UPDATE workspace_leases l SET expires_at=least(l.expires_at,$2,$3)
            FROM workspaces w WHERE w.seat_id=l.seat_id AND w.host=$1 AND l.closed_at IS NULL",
        )
        .bind(&obs.host)
        .bind(obs.expires_at)
        .bind(term.valid_until)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    }
    let recorded: i64 = sqlx::query_scalar(
        "INSERT INTO oe_host_observations(host,revision,controller_id,policy_revision,
        observed_at,valid_until,verdict,held,disposition) SELECT host,revision,controller_id,policy_revision,
        observed_at,valid_until,verdict,held,'accepted' FROM oe_host_sessions WHERE host=$1
        RETURNING revision",
    )
    .bind(&obs.host)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    // Waiting on the journal can outlast a signed observation, the term
    // or the controller. Rolling back would restore the previous, possibly
    // longer-lived grant. Keep containment but do not acknowledge new proof.
    let renewal = (lapsed && was_compliant && !held && verdict == "compliant")
        .then_some(proof_audit::Source::Host(&rules));
    let current = proof_audit::finish(&mut tx, term.organization_id, renewal, async |tx| {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM oe_host_sessions s
             JOIN oe_audit_retention r ON r.singleton AND r.stream_epoch=s.epoch AND NOT r.review_required
             WHERE s.host=$1 AND s.controller_id=$2 AND s.revision=$3
               AND s.valid_until>clock_timestamp() AND oe_live_host(s.host,s.backend_pid,s.backend_since))",
        )
        .bind(&obs.host)
        .bind(obs.controller_id)
        .bind(recorded)
        .fetch_one(&mut **tx)
        .await
        .map_err(db)
    })
    .await?;
    if !current {
        sqlx::query("SELECT oe_fence_host($1)")
            .bind(&obs.host)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        sqlx::query(
            "UPDATE oe_host_sessions SET valid_until=least(valid_until,clock_timestamp()) WHERE host=$1",
        )
        .bind(&obs.host)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        sqlx::query(
            "UPDATE oe_host_observations SET disposition='containment_only'
             WHERE host=$1 AND controller_id=$2 AND revision=$3",
        )
        .bind(&obs.host)
        .bind(obs.controller_id)
        .bind(recorded)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    }
    tx.commit().await.map_err(db)?;
    if current {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(STALE)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    revision: i64,
    reference: String,
}

async fn release(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(host): Path<String>,
    Json(input): Json<Release>,
) -> Result<StatusCode> {
    if !(1..=64).contains(&input.reference.len())
        || !input
            .reference
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
    {
        return Err(INVALID);
    }
    let (mut tx, actor) = reports::begin(&site, &headers).await?;
    let (revision, rules) = policy(&mut tx).await?;
    let term = proof_term(&site.licenses, &mut tx).await?;
    if !rules.is_some_and(|r| r.hosts.contains_key(&host)) {
        return Err(STALE);
    }
    lock_host(&mut tx, &host).await?;
    let mut staged = tx.begin().await.map_err(db)?;
    sqlx::query(
        "INSERT INTO history(actor_id,event,detail) VALUES($1,'workspace_host.released',$2)",
    )
    .bind(actor.id)
    .bind(json!({"host":host,"revision":input.revision,"reference":input.reference}))
    .execute(&mut *staged)
    .await
    .map_err(db)?;
    reports::check_session(&mut staged, &actor).await?;
    let changed=sqlx::query(
        "UPDATE oe_host_sessions s SET held=false,verdict=NULL,valid_until=NULL,revision=s.revision+1,
            controller_id=gen_random_uuid(),registered_at=clock_timestamp(),observed_at=NULL
         FROM oe_audit_retention r WHERE s.host=$1 AND s.revision=$2 AND s.policy_revision=$3
           AND r.singleton AND NOT r.review_required AND r.stream_epoch=s.epoch
           AND s.held AND s.verdict='compliant' AND s.valid_until>clock_timestamp()
           AND oe_live_host(s.host,s.backend_pid,s.backend_since) AND $5>clock_timestamp()
           AND EXISTS(SELECT FROM sessions WHERE session_id=$4 AND passkey_id IS NOT NULL)
           AND EXISTS(SELECT FROM company_control_versions WHERE revision=$3 AND created_by<>$6)")
        .bind(&host).bind(input.revision).bind(revision).bind(actor.session)
        .bind(term.valid_until).bind(actor.id).execute(&mut *staged).await.map_err(db)?;
    if changed.rows_affected() == 1 {
        staged.commit().await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Ok(StatusCode::NO_CONTENT);
    }
    staged.rollback().await.map_err(db)?;
    reports::finish(&site, tx, actor, "workspace_host.release_denied", json!({})).await?;
    Err(STALE)
}
