//! A lost observation cannot be reconstructed by reading a later version.
use super::{Effect, Error, Operation, Tx, Uuid, controls, valid_provider_grant};
use openemployee_domain::{
    Grant,
    integrations::{Method, Verification},
    presets::jobs,
};
use serde_json::Value;
use sqlx::FromRow;

#[derive(FromRow)]
struct Candidate {
    attempt: Uuid,
    proposal: Uuid,
    seat: Uuid,
    scope: String,
    revision: i64,
    policy: i64,
    digest: String,
    effect: Value,
    provider: String,
    definition: Value,
    grant_spec: Value,
}

// The caller owns the seat lock. Only reject an unreceipted observation
// tied to this lease and the original, still-authorized operation. Anything
// unrecognized retains the ordinary uncertain-dispatch path.
pub(crate) async fn discard_job_read(tx: &mut Tx<'_>, task: Uuid) -> Result<bool, Error> {
    let rows: Vec<Candidate> = sqlx::query_as(
        "SELECT a.id attempt,p.id proposal,s.id seat,a.run_scope scope,p.revision,
          p.policy_revision policy,p.digest,p.effect,c.provider,o.definition,g.grant_spec
         FROM tasks t JOIN seats s ON s.id=t.seat_id
         JOIN principals w ON w.id=s.principal_id AND w.enabled
         JOIN leases l ON l.task_id=t.id AND l.seat_id=s.id AND l.generation=s.generation
         JOIN proposals p ON p.task_id=t.id AND p.state='dispatching'
          AND p.revision=t.revision AND p.policy_revision=s.policy_revision
         JOIN attempts a ON a.proposal_id=p.id AND a.seat_id=s.id AND a.generation=l.generation
          AND a.outcome='dispatching' AND a.run_scope IS NOT NULL
          AND a.resource=p.effect#>>'{target,resource}' AND a.connection::text=p.effect#>>'{target,connection}'
         JOIN connections c ON c.id=a.connection AND c.enabled AND (c.team_id IS NULL OR c.team_id=s.team_id)
         JOIN operations o ON o.connection_id=c.id AND o.capability=p.effect->>'capability'
         JOIN eligible_bindings b ON b.team_id=s.team_id AND b.connection_id=c.id AND b.enabled
          AND b.capability=o.capability
         JOIN grants g ON g.binding_id=b.id AND g.seat_id=s.id AND g.revoked_at IS NULL
          AND g.grant_spec=b.grant_spec
         WHERE t.id=$1 AND t.state='running' AND NOT s.paused AND s.mode<>'replay'
          AND NOT EXISTS(SELECT FROM receipts WHERE attempt_id=a.id)
         FOR UPDATE OF t,p,a FOR SHARE OF w,c,o,b,g",
    )
    .bind(task)
    .fetch_all(&mut **tx)
    .await?;
    let Some(row) = rows.first() else {
        return Ok(false);
    };
    let (Some(preset), Ok(op), Ok(effect)) = (
        jobs::preset(&row.provider),
        serde_json::from_value::<Operation>(row.definition.clone()),
        serde_json::from_value::<Effect>(row.effect.clone()),
    ) else {
        return Ok(false);
    };
    if op.method != Method::Get
        || op.verification != Verification::Read
        || op.capability != effect.capability
        || !preset.operations().contains(&op)
        || op.validate_effect(&effect).is_err()
        || jobs::validate(&row.provider, &op, &effect).is_err()
        || !controls(tx).await?.allows_effect(&effect.capability)
        || row.scope != crate::qualification::run_fingerprint(tx, row.seat).await?
    {
        return Ok(false);
    }
    let base = crate::task_evidence::effect_digest(
        tx,
        task,
        &effect,
        effect.digest(task, row.revision, row.policy),
    )
    .await?;
    // MediaWiki also seals the endpoint, operation and credential version.
    // A retired reader or a changed connection cannot justify a fresh read.
    let expected = if row.provider == jobs::MEDIAWIKI {
        match super::selected_digest(tx, row.seat, &effect, base).await {
            Ok(digest) => digest,
            Err(Error::Denied | Error::Invalid(_) | Error::Domain(_) | Error::Conflict(_)) => {
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
    } else {
        base
    };
    if row.digest != expected {
        return Ok(false);
    }
    let now = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    if !rows.iter().any(|r| {
        serde_json::from_value::<Grant>(r.grant_spec.clone()).is_ok_and(|grant| {
            valid_provider_grant(&r.provider, &grant) && grant.matches(&effect, now)
        })
    }) {
        return Ok(false);
    }
    sqlx::query("UPDATE attempts SET outcome='rejected' WHERE id=$1")
        .bind(row.attempt)
        .execute(&mut **tx)
        .await?;
    sqlx::query("UPDATE proposals SET state='rejected' WHERE id=$1")
        .bind(row.proposal)
        .execute(&mut **tx)
        .await?;
    Ok(true)
}
