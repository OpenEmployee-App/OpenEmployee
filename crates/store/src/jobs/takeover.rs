use super::{Error, Human, Json, RolePack, TaskLock, Tx, Uuid};
use openemployee_domain::{Effect, Grant};

/// A transfer invalidates prior approvals, but an open action still describes
/// work the replacement must be allowed to do. A verified effect is context
/// the new worker must be able to see to avoid repeating it.
pub(super) async fn authorize(
    tx: &mut Tx<'_>,
    human: &Human,
    origin: &TaskLock,
    destination: Uuid,
) -> Result<(), Error> {
    let (role, replay, pinned): (Json<RolePack>, bool, Option<Uuid>) = sqlx::query_as(
        "SELECT r.pack,s.mode='replay',t.pinned_model
         FROM seats s JOIN principals p ON p.id=s.principal_id
         JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
         JOIN tasks t ON t.id=$3 JOIN seats original ON original.id=t.seat_id
         WHERE s.id=$1 AND s.team_id=$2 AND p.enabled AND NOT s.paused AND NOT s.release_pending
           AND (s.mode='replay')=(original.mode='replay')
         FOR SHARE OF s,p SKIP LOCKED",
    )
    .bind(destination)
    .bind(origin.team_id)
    .bind(origin.id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    if !crate::task_evidence::readable(tx, origin.id, human.id).await?
        || !crate::live::reply_access(tx, origin.id, destination, true).await?
    {
        return Err(Error::Denied);
    }
    let model = if let Some(id) = pinned {
        let model = crate::live::profile(tx, id).await?.ok_or(Error::Conflict(
            "the pinned model is unavailable for takeover",
        ))?;
        if !model.profile.available_to(origin.team_id, destination) {
            return Err(Error::Denied);
        }
        Some(model.profile)
    } else {
        None
    };
    let effects: Vec<(Json<Effect>,bool)> = sqlx::query_as(
        "SELECT effect,state='verified' FROM proposals WHERE task_id=$1 AND state IN ('proposed','verified')",
    ).bind(origin.id).fetch_all(&mut **tx).await?;
    if effects.is_empty() {
        return Ok(());
    }
    let grants = if replay {
        sqlx::query_scalar::<_, Json<Grant>>(
            "SELECT grant_spec FROM grants WHERE seat_id=$1 AND binding_id IS NULL
             AND revoked_at IS NULL FOR SHARE",
        )
        .bind(destination)
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(|g| g.0)
        .collect()
    } else {
        crate::live::grants_for(tx, destination).await?
    };
    let rules = crate::live::controls(tx).await?;
    let now = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    for (Json(effect), verified) in effects {
        if effect.capability == openemployee_domain::presets::jobs::confluence::RESTORE
            || !role.capabilities.contains(&effect.capability)
            || !rules.allows_effect(&effect.capability)
            || !grants.iter().any(|grant| grant.matches(&effect, now))
        {
            return Err(Error::Denied);
        }
        if verified && !replay {
            let source = format!("connection.{}", effect.target.connection.simple());
            if !rules.allows_source(&source)
                || model.as_ref().is_none_or(|m| !m.data.permits(&source))
            {
                return Err(Error::Denied);
            }
        }
    }
    Ok(())
}
