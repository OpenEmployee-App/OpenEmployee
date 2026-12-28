//! Rocket.Chat outgoing message integration. No REST or bot credential.
use crate::{
    Error, Human, Store,
    chat_routing::{admin, public_origin},
    work::log,
};
use openemployee_domain::{canonical_json, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

mod intake;

pub fn valid_origin(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    url.scheme() == "https"
        && url.origin().ascii_serialization() == raw
        && url.port() != Some(0)
        && url.domain().is_some_and(|host| {
            host.len() <= 253
                && host.contains('.')
                && !host.ends_with(".localhost")
                && host.split('.').all(|label| {
                    (1..=63).contains(&label.len())
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
        })
}

pub fn valid_id(value: &str) -> bool {
    (8..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub fn valid_token(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub const TRIGGER: &str = "!openemployee";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: Uuid,
    pub team_id: Uuid,
    pub label: String,
    pub origin: String,
    pub server_origin: String,
    pub channel_id: String,
    pub post_as_id: String,
    pub token_sha256: String,
}

impl Plan {
    fn audience(&self) -> String {
        format!("{}/api/v1/ingress/rocket-chat/{}", self.origin, self.id)
    }
    pub fn preview(&self) -> Result<Value, Error> {
        if self.id.is_nil()
            || self.team_id.is_nil()
            || !public_origin(&self.origin)
            || !valid_origin(&self.server_origin)
            || !valid_id(&self.channel_id)
            || !valid_id(&self.post_as_id)
            || self.channel_id == self.post_as_id
            || !valid_token(&self.token_sha256)
            || !(1..=80).contains(&self.label.chars().count())
            || self.label.trim() != self.label
            || self.label.chars().any(char::is_control)
        {
            return Err(Error::Invalid("Rocket.Chat receiver settings"));
        }
        let review =
            json!({"plan":self,"audience":self.audience(),"trigger":TRIGGER,"reply":"none"});
        Ok(json!({"digest":sha256(&canonical_json(&review)),"review":review}))
    }
}

impl Store {
    pub async fn configure_rocket_chat(
        &self,
        who: &Human,
        plan: &Plan,
        digest: &str,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        let checked = plan.preview()?;
        if checked["digest"] != digest {
            return Err(Error::Conflict("Review the Rocket.Chat receiver again."));
        }
        let inserted = sqlx::query(
            "INSERT INTO connections(id,team_id,label,provider,endpoint)
             SELECT $1,$2,$3,'rocket_chat',$4 WHERE EXISTS(SELECT FROM teams WHERE id=$2)
               AND NOT EXISTS(SELECT FROM slack_app_setups WHERE id=$1)
             ON CONFLICT DO NOTHING",
        )
        .bind(plan.id)
        .bind(plan.team_id)
        .bind(&plan.label)
        .bind(&plan.server_origin)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 1 {
            let row=sqlx::query(
                "INSERT INTO rocket_chat_ingress(connection_id,server_origin,channel_id,post_as_id,audience,token_sha256,digest)
                 VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING"
            ).bind(plan.id).bind(&plan.server_origin).bind(&plan.channel_id).bind(&plan.post_as_id)
                .bind(plan.audience()).bind(&plan.token_sha256).bind(digest).execute(&mut *tx).await?;
            if row.rows_affected() != 1 {
                return Err(Error::Conflict(
                    "This Rocket.Chat channel or webhook is already registered.",
                ));
            }
            log(
                &mut tx,
                who.id(),
                None,
                "rocket_chat.configured",
                json!({"connection":plan.id,"digest":digest}),
            )
            .await?;
        } else {
            sqlx::query(
                "SELECT 1 FROM connections c JOIN rocket_chat_ingress r ON c.id=r.connection_id
                 WHERE c.id=$1 AND c.enabled AND c.provider='rocket_chat' AND c.team_id=$2 AND c.label=$3
                   AND c.endpoint=r.server_origin AND r.digest=$4 AND r.retired_at IS NULL
                 FOR SHARE OF c,r"
            ).bind(plan.id).bind(plan.team_id).bind(&plan.label).bind(digest)
                .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("Check the existing Rocket.Chat settings."))?;
        }
        tx.commit().await?;
        Ok(checked)
    }
}
