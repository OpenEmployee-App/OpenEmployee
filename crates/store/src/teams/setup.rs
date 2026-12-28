//! Guided Teams setup registers a receiver, never a Graph sender or a tool grant.
use super::{DEFAULT_KEYS, Error, Human, Store, log};
use crate::chat_routing::admin;
use openemployee_domain::{canonical_json, presets::Preset, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[cfg(test)]
mod tests;

#[derive(Deserialize, Serialize, PartialEq, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
pub struct TeamsSetup {
    pub id: Uuid,
    pub label: String,
    pub team_id: Option<Uuid>,
    pub tenant_id: Uuid,
    pub bot_id: Uuid,
    pub service_url: String,
}

impl TeamsSetup {
    pub fn preview(&self) -> Result<Value, Error> {
        if self.id.is_nil()
            || self.tenant_id.is_nil()
            || self.bot_id.is_nil()
            || self.team_id.is_some_and(|id| id.is_nil())
            || !(1..=80).contains(&self.label.chars().count())
            || self.label.trim() != self.label
            || self.label.chars().any(char::is_control)
        {
            return Err(Error::Invalid("Teams connection details"));
        }
        // The signed activity and its payload must match the same literal URL.
        let service = self
            .service_url
            .strip_prefix("https://smba.trafficmanager.net/")
            .ok_or(Error::Invalid("Teams service URL"))?;
        let region = service.strip_suffix('/').unwrap_or(service);
        if !(1..=64).contains(&region.len())
            || !region
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(Error::Invalid("Teams service region"));
        }
        let review = json!({"plan":self,"signing_keys":DEFAULT_KEYS});
        Ok(json!({"digest":sha256(&canonical_json(&review)),"review":review}))
    }
}

// Only the original intake-only configuration can confirm a guided setup.
// The conversation picker doesn't include the bot or regional service URL.
async fn receiver(tx: &mut super::Tx<'_>, id: Uuid) -> Result<Option<TeamsSetup>, Error> {
    Ok(sqlx::query_as(
        "SELECT c.id,c.label,c.team_id,i.tenant AS tenant_id,i.bot_app_id AS bot_id,i.service_url
         FROM connections c JOIN teams_ingress i ON i.connection_id=c.id
         WHERE c.id=$1 AND c.provider='teams' AND c.endpoint=$2 AND c.enabled
           AND i.jwks_endpoint=$3 AND c.secret IS NULL
           AND NOT EXISTS(SELECT 1 FROM operations o WHERE o.connection_id=c.id)
         FOR SHARE OF c,i",
    )
    .bind(id)
    .bind(
        Preset::Teams
            .default_endpoint()
            .expect("Teams Graph endpoint"),
    )
    .bind(DEFAULT_KEYS)
    .fetch_optional(&mut **tx)
    .await?)
}

impl Store {
    pub async fn teams_receiver_status(&self, human: &Human, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        let current = receiver(&mut tx, id).await?.ok_or(Error::NotFound)?;
        let preview = current.preview()?;
        admin(&mut tx, human).await?;
        tx.commit().await?;
        Ok(json!({"connection":id,"digest":preview["digest"]}))
    }

    pub async fn register_teams_receiver(
        &self,
        human: &Human,
        plan: &TeamsSetup,
        digest: &str,
    ) -> Result<Uuid, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        if plan.preview()?["digest"] != digest {
            return Err(Error::Conflict(
                "Teams setup changed. Review the connection again.",
            ));
        }
        // A single bot has one configured messaging endpoint. Concurrent
        // submissions with different local IDs must not both claim it.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("teams-receiver:{}:{}", plan.tenant_id, plan.bot_id))
            .execute(&mut *tx)
            .await?;
        let endpoint = Preset::Teams
            .default_endpoint()
            .expect("Teams Graph endpoint");
        let created = sqlx::query(
            "INSERT INTO connections(id,provider,label,team_id,endpoint)
             SELECT $1,'teams',$2,$3,$4
             WHERE ($3::uuid IS NULL OR EXISTS(SELECT 1 FROM teams WHERE id=$3))
               AND NOT EXISTS(SELECT 1 FROM slack_app_setups WHERE id=$1)
               AND NOT EXISTS(SELECT 1 FROM teams_ingress i JOIN connections c ON c.id=i.connection_id
                   WHERE c.enabled AND i.tenant=$5 AND i.bot_app_id=$6)
             ON CONFLICT DO NOTHING"
        )
        .bind(plan.id).bind(&plan.label).bind(plan.team_id).bind(endpoint)
        .bind(plan.tenant_id).bind(plan.bot_id).execute(&mut *tx).await?;
        if created.rows_affected() == 1 {
            sqlx::query(
                "INSERT INTO teams_ingress(connection_id,tenant,bot_app_id,service_url,jwks_endpoint)
                 VALUES($1,$2,$3,$4,$5)"
            ).bind(plan.id).bind(plan.tenant_id).bind(plan.bot_id).bind(&plan.service_url)
                .bind(DEFAULT_KEYS).execute(&mut *tx).await?;
            log(
                &mut tx,
                human.id(),
                None,
                "teams.receiver_registered",
                json!({"connection":plan.id,"digest":digest}),
            )
            .await?;
        } else if receiver(&mut tx, plan.id).await?.as_ref() != Some(plan) {
            return Err(Error::Conflict(
                "Check the team and existing Teams bot connection before registering another receiver.",
            ));
        }
        // The tenant/bot lock and receiver read can outlive the sign-in,
        // including on a retry that finds an existing receiver.
        admin(&mut tx, human).await?;
        tx.commit().await?;
        Ok(plan.id)
    }
}
