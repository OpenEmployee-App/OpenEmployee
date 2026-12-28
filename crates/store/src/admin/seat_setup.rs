//! Project only the setup choices available to the signed-in manager.
use super::*;
use openemployee_domain::{RolePack, canonical_json, sha256};
use serde_json::Value;

pub(super) async fn require_role(tx: &mut Tx<'_>, who: &Human, role: &str) -> Result<(), Error> {
    // The same visibility rule applies to a direct POST with a known digest.
    if sqlx::query(
        "SELECT 1 FROM seats s JOIN memberships m ON m.team_id=s.team_id
         WHERE s.role=$1 AND m.principal_id=$2 AND m.role='owner' LIMIT 1 FOR SHARE OF s,m",
    )
    .bind(role)
    .bind(who.id)
    .fetch_optional(&mut **tx)
    .await?
    .is_none()
    {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(super) async fn review(
    tx: &mut Tx<'_>,
    who: &Human,
    body: &Deploy,
    paused: bool,
    key: &str,
) -> Result<String, Error> {
    // Even the first two deliveries of a key may arrive concurrently.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("seat-setup:{}:{key}", who.id))
        .execute(&mut **tx)
        .await?;
    Ok(sha256(&canonical_json(&json!([
        "seat-setup.v1",
        body,
        paused
    ]))))
}

pub(super) async fn receipt(
    tx: &mut Tx<'_>,
    who: &Human,
    key: &str,
    digest: &str,
    team: Uuid,
) -> Result<Option<(Uuid, bool, bool)>, Error> {
    let previous: Option<(String, Uuid, Uuid, bool, bool)> = sqlx::query_as(
        "SELECT r.intent_digest,s.id,s.team_id,s.paused,s.release_pending
         FROM seat_setup_receipts r JOIN seats s ON r.seat_id=s.id
         WHERE r.actor_id=$1 AND r.request_key=$2 FOR SHARE OF s",
    )
    .bind(who.id)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((original, id, owner, paused, pending)) = previous {
        if original != digest || owner != team {
            return Err(Error::Conflict(
                "The setup request changed. Review the new settings.",
            ));
        }
        // Recover the existing employee's current status; never resend grants
        // or change a subsequent pause, even after a lost creation response.
        return Ok(Some((id, paused, pending)));
    }
    Ok(None)
}

pub(super) async fn tested(tx: &mut Tx<'_>, body: &Deploy, model: Uuid) -> Result<(), Error> {
    sqlx::query("SELECT 1 FROM model_replay_checks WHERE profile_id=$1 AND role=$2 AND role_digest=$3 FOR SHARE")
        .bind(model).bind(&body.role).bind(&body.digest).fetch_optional(&mut **tx).await?
        .ok_or(Error::Conflict("This model needs a verified replay of the exact role version."))?;
    Ok(())
}

impl Store {
    pub async fn seat_setup_options(
        &self,
        who: &Human,
        team: Option<Uuid>,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let admin = current_human(&mut tx, who).await? == "admin";
        let teams: Vec<TeamView> = sqlx::query_as(
            "SELECT t.id,t.label FROM teams t WHERE $1 OR EXISTS (
                SELECT 1 FROM memberships m WHERE m.team_id=t.id
                  AND m.principal_id=$2 AND m.role='owner')
             ORDER BY t.label,t.id",
        )
        .bind(admin)
        .bind(who.id)
        .fetch_all(&mut *tx)
        .await?;
        if (!admin && teams.is_empty()) || team.is_some_and(|id| !teams.iter().any(|t| t.id == id))
        {
            return Err(Error::Denied);
        }
        let rules = crate::live::controls(&mut tx).await?;
        let mut options = json!({"teams":teams,"team_id":team,"roles":[],"models":[],
            "bindings":[],"require_release_signoff":rules.require_release_signoff});
        if let Some(team) = team {
            // An existing seat's exception never applies to a newly created one.
            let models: Vec<(Uuid, Json<ModelProfile>, bool)> = sqlx::query_as(
                "SELECT id,profile,secret IS NULL FROM model_profiles WHERE enabled ORDER BY profile->>'label',id",
            )
            .fetch_all(&mut *tx)
            .await?;
            let models: Vec<_> = models
                .into_iter()
                .filter(|(_, p, _)| {
                    (p.teams.is_empty() && p.seats.is_empty()) || p.teams.contains(&team)
                })
                .collect();
            let ids: Vec<_> = models.iter().map(|(id, _, _)| *id).collect();
            // Show the effect of policy without exposing source names, provider
            // configuration or grants for other teams. These are not new grants.
            options["models"] = Value::Array(models.iter().map(|(id,p,unkeyed)| {
                let allows = |source| p.data.permits(source) && rules.allows_source(source);
                json!({
                    "id":id, "label":p.label, "model":p.model, "max_call_micros":p.max_call_micros,
                    "task_instructions":allows("human.request"),
                    "knowledge_search":allows("knowledge.search") && rules.allows_effect("knowledge.search"),
                    "can_practice":admin && *unkeyed && p.max_call_micros == Some(0) && allows("role.replay")
                })
            }).collect());
            options["roles"] = roles(&mut tx, who, admin, &ids).await?;
            options["bindings"] = bindings(&mut tx, team, &rules, &models).await?;
        }
        tx.commit().await?;
        Ok(options)
    }
}

async fn roles(tx: &mut Tx<'_>, who: &Human, admin: bool, models: &[Uuid]) -> Result<Value, Error> {
    #[derive(FromRow)]
    struct Version {
        role: String,
        digest: String,
        pack: Json<RolePack>,
        created_at: chrono::DateTime<chrono::Utc>,
        verified_models: Vec<Uuid>,
    }
    // Match export_role: an owner may inspect versions of roles used by their teams.
    let rows: Vec<Version> = sqlx::query_as(
        "SELECT r.role,r.digest,r.pack,r.created_at,
                ARRAY(SELECT c.profile_id FROM model_replay_checks c
                      WHERE c.role=r.role AND c.role_digest=r.digest
                        AND c.profile_id=ANY($3) ORDER BY c.profile_id) AS verified_models
         FROM role_versions r WHERE $1 OR EXISTS (
            SELECT 1 FROM seats s JOIN memberships m ON s.team_id=m.team_id
            WHERE s.role=r.role AND m.principal_id=$2 AND m.role='owner')
         ORDER BY r.created_at DESC,r.role,r.digest",
    )
    .bind(admin)
    .bind(who.id)
    .bind(models)
    .fetch_all(&mut **tx)
    .await?;
    Ok(Value::Array(rows.into_iter().filter(|r|
        r.role == r.pack.role && r.pack.validate().is_ok() && r.pack.digest() == r.digest
    ).map(|r| json!({
        "role":r.role,"digest":r.digest,"title":r.pack.title,"mission":r.pack.mission,
        "capabilities":r.pack.capabilities,"created_at":r.created_at,"verified_models":r.verified_models
    })).collect()))
}

async fn bindings(
    tx: &mut Tx<'_>,
    team: Uuid,
    rules: &openemployee_domain::controls::CompanyControls,
    models: &[(Uuid, Json<ModelProfile>, bool)],
) -> Result<Value, Error> {
    #[derive(FromRow)]
    struct Binding {
        id: Uuid,
        label: String,
        provider: String,
        grant_spec: Json<Grant>,
    }
    let rows: Vec<Binding> = sqlx::query_as(
        "SELECT b.id,c.label,c.provider,b.grant_spec
         FROM eligible_bindings b JOIN connections c ON c.id=b.connection_id
         WHERE b.team_id=$1 AND b.enabled AND c.enabled AND (c.team_id IS NULL OR c.team_id=$1)
            AND b.grant_spec->>'connection'=c.id::text AND b.grant_spec->>'capability'=b.capability
            AND (b.grant_spec->>'expires_at' IS NULL OR (b.grant_spec->>'expires_at')::timestamptz>clock_timestamp())
         ORDER BY c.label,b.capability,b.grant_spec->>'resource',b.id",
    )
    .bind(team).fetch_all(&mut **tx).await?;
    // Never serialize the connection or the allowed values of restricted arguments.
    let mut choices = Vec::new();
    for row in rows {
        let grant = row.grant_spec.0;
        if !rules.allows_effect(&grant.capability)
            || !crate::live::valid_provider_grant(&row.provider, &grant)
        {
            continue;
        }
        let source = format!("connection.{}", grant.connection.simple());
        let result_models: Vec<_> = models
            .iter()
            .filter(|(_, p, _)| rules.allows_source(&source) && p.data.permits(&source))
            .map(|(id, _, _)| id)
            .collect();
        choices.push(json!({
            "id":row.id,"label":row.label,"provider":row.provider,
            "capability":grant.capability,"resource":grant.resource,
            "include_children":grant.include_children,
            "require_review":grant.require_review || grant.capability == search::CAP
                || rules.require_review.contains(&grant.capability),
            "expires_at":grant.expires_at,"restricted_arguments":grant.arguments.keys().collect::<Vec<_>>(),
            "result_models":result_models
        }));
    }
    Ok(Value::Array(choices))
}
