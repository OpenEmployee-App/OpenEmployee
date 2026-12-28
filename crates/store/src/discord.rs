//! A Discord application has one reviewed server and guild command. Its
//! public key verifies requests; this receiver has no posting credential.
use crate::{
    Error, Human, Store,
    chat_routing::{admin, public_origin},
    work::log,
};
use ed25519_dalek::VerifyingKey;
use openemployee_domain::{canonical_json, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

mod interaction;
pub use interaction::Reply;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: Uuid,
    pub team_id: Uuid,
    pub label: String,
    pub origin: String,
    pub application_id: String,
    pub guild_id: String,
    pub command_id: String,
    pub public_key: String,
}

pub fn snowflake(id: &str) -> bool {
    (15..=20).contains(&id.len())
        && !id.starts_with('0')
        && id.bytes().all(|b| b.is_ascii_digit())
        && id.parse::<u64>().is_ok()
}

fn verifying_key(bytes: &[u8]) -> Option<VerifyingKey> {
    let key = VerifyingKey::from_bytes(bytes.try_into().ok()?).ok()?;
    (!key.is_weak()).then_some(key)
}

impl Plan {
    fn audience(&self) -> String {
        format!("{}/api/v1/ingress/discord/{}", self.origin, self.id)
    }

    pub fn preview(&self) -> Result<Value, Error> {
        if self.id.is_nil()
            || self.team_id.is_nil()
            || !public_origin(&self.origin)
            || !(1..=80).contains(&self.label.chars().count())
            || self.label.trim() != self.label
            || self.label.chars().any(char::is_control)
            || ![&self.application_id, &self.guild_id, &self.command_id]
                .iter()
                .all(|v| snowflake(v))
            || self.application_id == self.guild_id
            || self.application_id == self.command_id
            || self.command_id == self.guild_id
            || self.public_key.len() != 64
            || hex::decode(&self.public_key)
                .ok()
                .and_then(|key| verifying_key(&key))
                .is_none()
        {
            return Err(Error::Invalid("Discord receiver settings"));
        }
        let review = json!({"plan": self, "audience": self.audience(),
            "command": "/openemployee request", "reply": "ephemeral_acknowledgment"});
        Ok(json!({"review":review, "digest":sha256(&canonical_json(&review))}))
    }
}

impl Store {
    pub async fn configure_discord(
        &self,
        who: &Human,
        plan: &Plan,
        digest: &str,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        let preview = plan.preview()?;
        if preview["digest"] != digest {
            return Err(Error::Conflict("Review the Discord settings again."));
        }
        let key =
            hex::decode(&plan.public_key).map_err(|_| Error::Invalid("Discord public key"))?;
        let created = sqlx::query(
            "INSERT INTO connections(id, label, provider, team_id, endpoint)
             SELECT $1,$2,'discord',$3,'https://discord.com/api/v10'
             WHERE EXISTS(SELECT FROM teams WHERE id=$3)
               AND NOT EXISTS(SELECT FROM slack_app_setups WHERE id=$1)
             ON CONFLICT DO NOTHING",
        )
        .bind(plan.id)
        .bind(&plan.label)
        .bind(plan.team_id)
        .execute(&mut *tx)
        .await?;
        if created.rows_affected() == 1 {
            let row = sqlx::query(
                "INSERT INTO discord_ingress
                 (connection_id,application_id,guild_id,command_id,public_key,audience,digest)
                 VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
            )
            .bind(plan.id)
            .bind(&plan.application_id)
            .bind(&plan.guild_id)
            .bind(&plan.command_id)
            .bind(&key)
            .bind(plan.audience())
            .bind(digest)
            .execute(&mut *tx)
            .await?;
            if row.rows_affected() != 1 {
                return Err(Error::Conflict(
                    "This Discord app or command is already registered.",
                ));
            }
            log(
                &mut tx,
                who.id(),
                None,
                "discord.configured",
                json!({"connection":plan.id,"digest":digest}),
            )
            .await?;
        } else {
            sqlx::query(
                "SELECT 1 FROM discord_ingress d JOIN connections c ON c.id=d.connection_id
                 WHERE c.id=$1 AND c.enabled AND c.provider='discord' AND c.team_id=$2
                   AND c.label=$3 AND d.digest=$4 AND d.public_key=$5 FOR SHARE OF d,c",
            )
            .bind(plan.id)
            .bind(plan.team_id)
            .bind(&plan.label)
            .bind(digest)
            .bind(&key)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Conflict("Check the saved Discord receiver."))?;
        }
        tx.commit().await?;
        Ok(preview)
    }
}
