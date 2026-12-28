//! Signed observations are bound to one passkey sign-in and one policy.
use super::{
    Official, private_json, proof_audit, proof_term,
    reports::{self, Tx},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use chrono::{DateTime, Duration, Utc};
use ed25519_dalek::{Signature, VerifyingKey};
use openemployee_domain::{
    controls::{CompanyControls, ReviewProof},
    sha256,
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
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
    sqlx::raw_sql(include_str!("posture.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("proof_audit.sql"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

pub(super) fn routes() -> Router<Official> {
    Router::new()
        .route("/api/v1/enterprise/posture", post(challenge))
        .route(
            "/api/v1/enterprise/posture/signals",
            post(observe).layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route("/api/v1/enterprise/posture/holds", get(holds))
        .route(
            "/api/v1/enterprise/posture/holds/{id}/release",
            post(release),
        )
}

pub(crate) fn key(proof: &ReviewProof) -> Result<VerifyingKey> {
    let raw = B64.decode(&proof.public_key).map_err(|_| INVALID)?;
    let key = VerifyingKey::from_bytes(raw.as_slice().try_into().map_err(|_| INVALID)?)
        .map_err(|_| INVALID)?;
    if key.is_weak() {
        return Err(INVALID);
    }
    Ok(key)
}

async fn policy(tx: &mut Tx<'_>) -> Result<(i64, ReviewProof)> {
    let (revision, DbJson(controls)): (i64, DbJson<CompanyControls>) = sqlx::query_as(
        "SELECT revision,rules FROM company_control_versions ORDER BY revision DESC LIMIT 1",
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?
    .ok_or(STALE)?;
    Ok((revision, controls.review_proof.ok_or(STALE)?))
}

async fn challenge(State(site): State<Official>, headers: HeaderMap) -> Result<impl IntoResponse> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let who = site
        .core
        .authenticate(token)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let mut tx = site.core.postgres().begin().await.map_err(db)?;
    let term = proof_term(&site.licenses, &mut tx).await?;
    let (version, rule) = policy(&mut tx).await?;
    let (session,epoch):(Uuid,Uuid)=sqlx::query_as(
        "SELECT s.session_id,r.stream_epoch FROM sessions s
         JOIN principals p ON p.id=s.principal_id JOIN oe_audit_retention r ON r.singleton AND NOT r.review_required
         WHERE p.enabled AND p.id=$1 AND s.digest=$2 AND s.passkey_id IS NOT NULL
           AND s.expires_at>clock_timestamp() AND s.revoked_at IS NULL AND local_session_eligible(s)
         FOR SHARE OF p,s,r"
    ).bind(who.id()).bind(Sha256::digest(token.as_bytes()).to_vec())
        .fetch_optional(&mut *tx).await.map_err(db)?.ok_or(DENIED)?;
    sqlx::query(
        "DELETE FROM oe_review_sessions WHERE session_id=$1 AND
        (policy_revision<>$2 OR epoch<>$3 OR license_id<>$4 OR license_revision<>$5)",
    )
    .bind(session)
    .bind(version)
    .bind(epoch)
    .bind(term.license_id)
    .bind(i64::from(term.revision))
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query("INSERT INTO oe_review_sessions(session_id,principal_id,policy_revision,epoch,license_id,license_revision)
        VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING")
        .bind(session).bind(who.id()).bind(version).bind(epoch).bind(term.license_id).bind(i64::from(term.revision))
        .execute(&mut *tx).await.map_err(db)?;
    let (challenge,until,held):(Uuid,Option<DateTime<Utc>>,bool)=sqlx::query_as(
        "SELECT b.challenge,oe_review_evidence_until(b.principal_id,b.session_id,NULL),
          coalesce(d.blocked,false) FROM oe_review_sessions b LEFT JOIN oe_review_devices d ON d.id=b.device_id
          WHERE b.session_id=$1 AND b.policy_revision=$2")
        .bind(session).bind(version).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(STALE)?;
    tx.commit().await.map_err(db)?;
    Ok(private_json(
        json!({"challenge":challenge,"actor":who.id(),"organization":term.organization_id,
        "policy_revision":version,"provider":rule.provider,"tenant":rule.tenant,
        "valid_until":until,"on_hold":held}),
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
    device: Uuid,
    actor: Option<Uuid>,
    challenge: Option<Uuid>,
    observed_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    verdict: String,
}

fn verify(rule: &ReviewProof, envelope: Envelope) -> Result<Signal> {
    let signature = Signature::from_slice(&B64.decode(envelope.signature).map_err(|_| DENIED)?)
        .map_err(|_| DENIED)?;
    let message = format!("openemployee-posture-v1.{}", envelope.payload);
    key(rule)?
        .verify_strict(message.as_bytes(), &signature)
        .map_err(|_| DENIED)?;
    let payload = B64.decode(envelope.payload).map_err(|_| INVALID)?;
    let signal: Signal = serde_json::from_slice(&payload).map_err(|_| INVALID)?;
    if rule.provider != signal.provider
        || rule.tenant != signal.tenant
        || signal.device.is_nil()
        || !matches!(
            signal.verdict.as_str(),
            "compliant" | "noncompliant" | "unknown" | "quarantined"
        )
        || signal.expires_at <= signal.observed_at
        || signal.expires_at - signal.observed_at > Duration::minutes(5)
        || (signal.verdict == "compliant" && (signal.challenge.is_none() || signal.actor.is_none()))
    {
        return Err(INVALID);
    }
    Ok(signal)
}

async fn observe(State(site): State<Official>, Json(input): Json<Envelope>) -> Result<StatusCode> {
    let mut tx = site.core.postgres().begin().await.map_err(db)?;
    let (version, rule) = policy(&mut tx).await?;
    let signal = verify(&rule, input)?;
    let term = proof_term(&site.licenses, &mut tx).await?;
    if term.organization_id != signal.organization || signal.policy_revision != version {
        return Err(DENIED);
    }
    let compliant = signal.verdict == "compliant";
    if compliant && signal.observed_at < term.valid_from {
        return Err(STALE);
    }
    let adverse = matches!(signal.verdict.as_str(), "noncompliant" | "quarantined");
    let device_hash =
        sha256(format!("{}:{}:{}", rule.provider, rule.tenant, signal.device).as_bytes());
    let previous: Option<i64> = if compliant {
        sqlx::query_scalar(
            "SELECT generation FROM oe_review_devices WHERE device_hash=$1
             AND policy_revision=$2 AND verdict='compliant' AND NOT blocked FOR UPDATE",
        )
        .bind(&device_hash)
        .bind(version)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
    } else {
        None
    };
    // A late positive cannot overwrite a newer risk event. At equal times a
    // negative wins. Crossing a device-wide expiry starts a new generation:
    // one fresh sign-in cannot revive another session's longer approval.
    let (device,generation):(Uuid,i64)=sqlx::query_as(
        "INSERT INTO oe_review_devices AS d(device_hash,policy_revision,observed_at,expires_at,verdict,blocked)
        SELECT $1,$2,$3,$4,$5,$6
        WHERE $3::timestamptz<=clock_timestamp() AND $4::timestamptz>clock_timestamp()
          AND $7::timestamptz>clock_timestamp()
        ON CONFLICT(device_hash) DO UPDATE SET
          observed_at=excluded.observed_at,expires_at=excluded.expires_at,
          verdict=excluded.verdict,policy_revision=excluded.policy_revision,
          blocked=d.blocked OR excluded.blocked,revision=d.revision+1,
          generation=d.generation+CASE
            WHEN excluded.verdict='compliant' AND d.expires_at>clock_timestamp() THEN 0 ELSE 1 END
        WHERE (excluded.verdict<>'compliant' OR d.positive_after IS NULL OR excluded.observed_at>d.positive_after)
          AND (excluded.observed_at>d.observed_at OR
          (excluded.observed_at=d.observed_at AND
            ((d.verdict='compliant' AND excluded.verdict<>'compliant') OR (d.verdict='unknown' AND excluded.blocked))))
        RETURNING id,generation"
    ).bind(device_hash).bind(version).bind(signal.observed_at).bind(signal.expires_at)
        .bind(&signal.verdict).bind(adverse).bind(term.valid_until)
        .fetch_optional(&mut *tx).await.map_err(db)?.ok_or(STALE)?;
    if compliant {
        let written=sqlx::query(
            "WITH current_epoch AS (
                 SELECT stream_epoch FROM oe_audit_retention WHERE singleton AND NOT review_required FOR SHARE
             )
             UPDATE oe_review_sessions b SET device_id=$1,generation=$2,received_at=clock_timestamp(),
                 expires_at=least($3,$4)
             FROM sessions s,current_epoch r
             WHERE b.challenge=$5 AND b.principal_id=$6 AND b.policy_revision=$7 AND b.started_at<=$8
               AND (b.device_id IS NULL OR b.device_id=$1) AND s.session_id=b.session_id
               AND b.license_id=$9 AND b.license_revision=$10
               AND s.passkey_id IS NOT NULL AND s.expires_at>clock_timestamp()
               AND s.revoked_at IS NULL AND local_session_eligible(s)
               AND r.stream_epoch=b.epoch"
        ).bind(device).bind(generation).bind(signal.expires_at).bind(term.valid_until)
          .bind(signal.challenge).bind(signal.actor).bind(version).bind(signal.observed_at)
          .bind(term.license_id).bind(i64::from(term.revision)).execute(&mut *tx).await.map_err(db)?;
        if written.rows_affected() != 1 {
            return Err(STALE);
        }
        sqlx::query("INSERT INTO oe_review_device_owners(device_id,principal_id) VALUES($1,$2) ON CONFLICT DO NOTHING")
            .bind(device).bind(signal.actor).execute(&mut *tx).await.map_err(db)?;
    }
    let revision: i64 = sqlx::query_scalar(
        "INSERT INTO oe_review_observations(device_id,revision,policy_revision,observed_at,verdict,blocked,disposition)
         SELECT id,revision,policy_revision,observed_at,verdict,blocked,'accepted'
         FROM oe_review_devices WHERE id=$1 RETURNING revision"
    ).bind(device).fetch_one(&mut *tx).await.map_err(db)?;
    // A positive report only changes the generation after a coverage gap.
    let renewal = previous
        .filter(|old| *old != generation)
        .map(|_| proof_audit::Source::Device(&rule));
    let current = proof_audit::finish(&mut tx, term.organization_id, renewal, async |tx| {
        // Recording the observation can itself wait across a scheduled revision.
        if policy(tx).await?.0 != version {
            return Err(STALE);
        }
        let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut **tx)
            .await
            .map_err(db)?;
        if signal.observed_at > now || term.valid_until <= now {
            return Err(STALE);
        }
        Ok(signal.expires_at > now)
    })
    .await?;
    if !current {
        // Rolling back would restore an earlier, longer proof. A warning
        // already fenced the device; fence an expired positive as well so
        // a later check cannot revive another session's old approval.
        if compliant {
            sqlx::query("UPDATE oe_review_devices SET generation=generation+1 WHERE id=$1")
                .bind(device)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
        }
        sqlx::query(
            "UPDATE oe_review_observations SET disposition='containment_only'
             WHERE device_id=$1 AND revision=$2",
        )
        .bind(device)
        .bind(revision)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Err(STALE);
    }
    tx.commit().await.map_err(db)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    after: Option<Uuid>,
}

async fn holds(
    State(site): State<Official>,
    headers: HeaderMap,
    axum::extract::Query(page): axum::extract::Query<Page>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = reports::begin(&site, &headers).await?;
    let (version, _) = policy(&mut tx).await?;
    let term = proof_term(&site.licenses, &mut tx).await?;
    let mut items:Vec<serde_json::Value>=sqlx::query_scalar(
        "SELECT jsonb_build_object('id',d.id,'revision',d.revision,'verdict',d.verdict,
             'observed_at',d.observed_at,'expires_at',d.expires_at,
             'can_release',d.verdict='compliant' AND d.expires_at>clock_timestamp() AND d.policy_revision=$2
             AND EXISTS(SELECT FROM sessions s WHERE s.session_id=$4 AND s.passkey_id IS NOT NULL)
             AND EXISTS(SELECT FROM oe_review_sessions b JOIN oe_audit_retention r
                ON r.singleton AND NOT r.review_required AND r.stream_epoch=b.epoch
                JOIN sessions proof ON proof.session_id=b.session_id AND proof.principal_id=b.principal_id
                JOIN principals holder ON holder.id=proof.principal_id AND holder.enabled
                WHERE b.device_id=d.id AND b.generation=d.generation AND b.policy_revision=$2
                  AND b.license_id=$5 AND b.license_revision=$6
                  AND proof.passkey_id IS NOT NULL AND proof.revoked_at IS NULL
                  AND proof.expires_at>clock_timestamp() AND local_session_eligible(proof)
                  AND b.expires_at>clock_timestamp())
             AND NOT EXISTS (SELECT FROM oe_review_device_owners o WHERE o.device_id=d.id AND o.principal_id=$1))
         FROM oe_review_devices d WHERE blocked AND ($3::uuid IS NULL OR id>$3) ORDER BY id LIMIT 51")
        .bind(actor.id).bind(version).bind(page.after).bind(actor.session)
        .bind(term.license_id).bind(i64::from(term.revision)).fetch_all(&mut *tx).await.map_err(db)?;
    let mut next = None;
    if items.len() > 50 {
        items.truncate(50);
        next = Some(items[49]["id"].clone());
    }
    reports::finish(
        &site,
        tx,
        actor,
        "admin.device_holds_inspected",
        json!({"count":items.len()}),
    )
    .await?;
    Ok(private_json(json!({"items":items,"next":next})))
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
    Path(id): Path<Uuid>,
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
    let term = proof_term(&site.licenses, &mut tx).await?;
    // Fence policy replacement for the same interval as the device decision.
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended('oe:enterprise:policy',0))")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let version = match policy(&mut tx).await {
        Ok((version, _)) => Some(version),
        Err(STALE) => None,
        Err(error) => return Err(error),
    };
    // Lock the same observation, post-restore proof and authorizing term
    // through the journal write. Neither a release nor its audit entry may
    // survive an expired check.
    let deadline:Option<DateTime<Utc>>=sqlx::query_scalar(
        "SELECT least(d.expires_at,b.expires_at,proof.expires_at,
            proof.last_used_at+interval '30 minutes',$8)
         FROM oe_review_devices d
         JOIN oe_review_sessions b ON b.device_id=d.id AND b.generation=d.generation
            AND b.policy_revision=d.policy_revision AND b.license_id=$6 AND b.license_revision=$7
         JOIN sessions proof ON proof.session_id=b.session_id AND proof.principal_id=b.principal_id
         JOIN principals holder ON holder.id=proof.principal_id AND holder.enabled
         JOIN oe_audit_retention r ON r.singleton AND r.stream_epoch=b.epoch AND NOT r.review_required
         WHERE d.id=$1 AND d.revision=$2 AND d.blocked AND d.verdict='compliant'
           AND d.policy_revision=$3 AND d.expires_at>clock_timestamp() AND b.expires_at>clock_timestamp()
           AND proof.passkey_id IS NOT NULL AND proof.revoked_at IS NULL
           AND proof.expires_at>clock_timestamp() AND local_session_eligible(proof)
           AND EXISTS(SELECT FROM sessions s WHERE s.session_id=$4 AND s.passkey_id IS NOT NULL)
           AND NOT EXISTS(SELECT FROM oe_review_device_owners o WHERE o.device_id=d.id AND o.principal_id=$5)
         ORDER BY 1 DESC,b.session_id LIMIT 1 FOR UPDATE OF d FOR SHARE OF b,r,proof,holder"
    ).bind(id).bind(input.revision).bind(version).bind(actor.session).bind(actor.id)
        .bind(term.license_id).bind(i64::from(term.revision)).bind(term.valid_until)
        .fetch_optional(&mut *tx).await.map_err(db)?;
    if let Some(until) = deadline {
        let mut staged = tx.begin().await.map_err(db)?;
        sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,'posture.released',$2)")
            .bind(actor.id)
            .bind(json!({"device_id":id,"revision":input.revision,"reference":input.reference}))
            .execute(&mut *staged)
            .await
            .map_err(db)?;
        // Rotate every bound sign-in, keeping its device association so
        // the next check cannot silently switch the reviewer's device.
        sqlx::query(
            "UPDATE oe_review_sessions SET challenge=gen_random_uuid(),started_at=clock_timestamp(),
                generation=NULL,received_at=NULL,expires_at=NULL WHERE device_id=$1",
        )
        .bind(id)
        .execute(&mut *staged)
        .await
        .map_err(db)?;
        reports::check_session(&mut staged, &actor).await?;
        let current = site
            .licenses
            .require_in(&mut staged)
            .await
            .map_err(super::error)?;
        if current.license_id == term.license_id && current.revision == term.revision {
            // Also fence signed successes queued by a sign-in that had
            // not yet identified its device when the hold was released.
            let changed = sqlx::query(
                "UPDATE oe_review_devices SET blocked=false,positive_after=clock_timestamp(),
                     generation=generation+1,revision=revision+1
                 WHERE id=$1 AND revision=$2 AND blocked AND $3>clock_timestamp()",
            )
            .bind(id)
            .bind(input.revision)
            .bind(until)
            .execute(&mut *staged)
            .await
            .map_err(db)?;
            if changed.rows_affected() == 1 {
                staged.commit().await.map_err(db)?;
                tx.commit().await.map_err(db)?;
                return Ok(StatusCode::NO_CONTENT);
            }
        }
        staged.rollback().await.map_err(db)?;
    }
    // Journal only the authenticated administrator. Do not turn the
    // submitted device, revision or reference into a trusted audit fact.
    reports::finish(&site, tx, actor, "posture.release_denied", json!({})).await?;
    Err(STALE)
}
