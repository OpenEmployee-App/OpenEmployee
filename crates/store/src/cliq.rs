//! Receive a single reviewed US webhook-extension command. The CLI's
//! private Deluge bot remains independent and has no inbound route.
use crate::{
    Error, Human, Store,
    chat_routing::{admin, public_origin},
    work::log,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use openemployee_domain::{canonical_json, sha256};
use rsa::{PublicKey, pkcs8::DecodePublicKey, traits::PublicKeyParts};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

mod intake;

pub const SITE: &str = "https://cliq.zoho.com";
pub const COMMAND: &str = "openemployee";

pub fn numeric(raw: &str) -> bool {
    (1..=32).contains(&raw.len())
        && !raw.starts_with('0')
        && raw.bytes().all(|b| b.is_ascii_digit())
}

fn chat(raw: &str) -> bool {
    raw.strip_prefix("CT_")
        .and_then(|v| v.split_once('_'))
        .is_some_and(|(a, b)| numeric(a) && numeric(b))
}

fn public_key(raw: &str) -> Option<PublicKey> {
    if raw.len() > 1024 {
        return None;
    }
    let der = STANDARD.decode(raw).ok()?;
    let key = PublicKey::from_public_key_der(&der).ok()?;
    ((2048..=4096).contains(&key.n().bit_width()) && key.e_bytes().as_ref() == [1, 0, 1])
        .then_some(key)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: Uuid,
    pub team_id: Uuid,
    pub label: String,
    pub origin: String,
    pub organization_id: String,
    pub extension_id: String,
    pub chat_id: String,
    pub public_key: String,
}

impl Plan {
    fn audience(&self) -> String {
        format!("{}/api/v1/ingress/zoho-cliq/{}", self.origin, self.id)
    }

    pub fn preview(&self) -> Result<Value, Error> {
        if self.id.is_nil()
            || self.team_id.is_nil()
            || !public_origin(&self.origin)
            || !numeric(&self.organization_id)
            || !numeric(&self.extension_id)
            || !chat(&self.chat_id)
            || self.label.trim() != self.label
            || !(1..=80).contains(&self.label.chars().count())
            || self.label.chars().any(char::is_control)
            || public_key(&self.public_key).is_none()
        {
            return Err(Error::Invalid(
                "Cliq US extension, chat ID or RSA public key",
            ));
        }
        let review = json!({"plan":self,"audience":self.audience(),"command":COMMAND,
            "region":"US","reply":"none","key_sha256":sha256(&STANDARD.decode(&self.public_key).map_err(|_|Error::Invalid("Cliq public key"))?)});
        Ok(json!({"review":review,"digest":sha256(&canonical_json(&review))}))
    }
}

impl Store {
    pub async fn configure_cliq(
        &self,
        who: &Human,
        plan: &Plan,
        digest: &str,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        let checked = plan.preview()?;
        if checked["digest"] != digest {
            return Err(Error::Conflict("Review the Cliq receiver again."));
        }
        let created = sqlx::query(
            "INSERT INTO connections(id,label,team_id,provider,endpoint)
             SELECT $1,$2,$3,'zoho_cliq',$4 WHERE EXISTS(SELECT FROM teams WHERE id=$3)
               AND NOT EXISTS(SELECT FROM slack_app_setups WHERE id=$1)
             ON CONFLICT DO NOTHING",
        )
        .bind(plan.id)
        .bind(&plan.label)
        .bind(plan.team_id)
        .bind(SITE)
        .execute(&mut *tx)
        .await?;
        if created.rows_affected() == 1 {
            let row=sqlx::query(
                "INSERT INTO cliq_ingress(connection_id,organization_id,extension_id,chat_id,public_key,audience,digest)
                 VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING"
            ).bind(plan.id).bind(&plan.organization_id).bind(&plan.extension_id).bind(&plan.chat_id)
                .bind(&plan.public_key).bind(plan.audience()).bind(digest).execute(&mut *tx).await?;
            if row.rows_affected() != 1 {
                return Err(Error::Conflict(
                    "This Cliq extension or chat is already registered.",
                ));
            }
            log(
                &mut tx,
                who.id(),
                None,
                "zoho_cliq.configured",
                json!({"connection":plan.id,"digest":digest}),
            )
            .await?;
        } else {
            sqlx::query(
                "SELECT 1 FROM cliq_ingress z JOIN connections c ON c.id=z.connection_id
                 WHERE c.id=$1 AND c.provider='zoho_cliq' AND c.enabled AND c.team_id=$2 AND c.label=$3
                   AND z.retired_at IS NULL AND z.digest=$4 AND z.public_key=$5 AND c.endpoint=$6 FOR SHARE OF z,c"
            ).bind(plan.id).bind(plan.team_id).bind(&plan.label).bind(digest).bind(&plan.public_key).bind(SITE)
             .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("Check the saved Cliq receiver."))?;
        }
        tx.commit().await?;
        Ok(checked)
    }
}
