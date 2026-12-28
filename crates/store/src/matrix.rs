//! Inbound application service for a single reviewed Matrix room.
use crate::{
    Error, Human, Store,
    chat_routing::{admin, public_origin},
    work::log,
};
use openemployee_domain::{canonical_json, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

mod transaction;

pub fn dns(host: &str) -> bool {
    host.contains('.')
        && host.len() <= 253
        && !host.ends_with(".localhost")
        && host
            .rsplit('.')
            .next()
            .is_some_and(|s| s.bytes().any(|c| c.is_ascii_lowercase()))
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}

pub fn server(name: &str) -> bool {
    let (host, port) = name
        .split_once(':')
        .map_or((name, None), |(a, b)| (a, Some(b)));
    // Never lowercase a reviewed Matrix server name: case changes the MXID.
    dns(host) && port.is_none_or(|p| p.parse::<u16>().is_ok_and(|n| n > 0 && n.to_string() == p))
}

pub fn identifier(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
}

pub fn room(id: &str, server_name: &str) -> bool {
    let Some(room) = id.strip_prefix('!') else {
        return false;
    };
    let opaque = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    };
    id.len() <= 255
        && match room.split_once(':') {
            Some((local, domain)) => domain == server_name && opaque(local),
            // Room v12 uses the unpadded base64url create-event reference.
            None => room.len() == 43 && opaque(room),
        }
}

pub(crate) fn employee(id: &str, server_name: &str) -> bool {
    let Some((local, domain)) = id.strip_prefix('@').and_then(|s| s.split_once(':')) else {
        return false;
    };
    id.len() <= 255
        && domain == server_name
        && !local.is_empty()
        && !local.starts_with('_')
        && local.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b".=-/+".contains(&b) || b == b'_'
        })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receiver {
    pub server_name: String,
    pub service_id: String,
    pub sender_localpart: String,
    pub service_url: String,
    pub receiver_sha256: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: Uuid,
    pub team_id: Uuid,
    pub label: String,
    pub room_id: String,
    pub receiver: Receiver,
}

impl Plan {
    fn sender(&self) -> String {
        format!(
            "@{}:{}",
            self.receiver.sender_localpart, self.receiver.server_name
        )
    }
    pub fn preview(&self) -> Result<Value, Error> {
        let r = &self.receiver;
        let base = format!("/api/v1/ingress/matrix/{}", r.service_id);
        if self.id.is_nil()
            || self.team_id.is_nil()
            || !(1..=80).contains(&self.label.chars().count())
            || self.label.trim() != self.label
            || self.label.chars().any(char::is_control)
            || !server(&r.server_name)
            || !room(&self.room_id, &r.server_name)
            || !identifier(&r.service_id)
            || !r.sender_localpart.strip_prefix('_').is_some_and(identifier)
            || self.sender().len() > 255
            || !r.service_url.strip_suffix(&base).is_some_and(public_origin)
            || r.receiver_sha256.len() != 64
            || !r
                .receiver_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(Error::Invalid("Matrix room or registration"));
        }
        let review = json!({"plan":self,"sender":self.sender(),"audience":r.service_url,
            "command":"!openemployee","reply":"none"});
        Ok(json!({"digest":sha256(&canonical_json(&review)),"review":review}))
    }
}

impl Store {
    pub async fn configure_matrix(
        &self,
        who: &Human,
        plan: &Plan,
        digest: &str,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        let checked = plan.preview()?;
        if checked["digest"] != digest {
            return Err(Error::Conflict("Review the Matrix room again."));
        }
        let r = &plan.receiver;
        let new = sqlx::query(
            "INSERT INTO connections(id,label,team_id,provider,endpoint)
             SELECT $1,$2,$3,'matrix',$4 WHERE EXISTS(SELECT FROM teams WHERE id=$3)
                AND NOT EXISTS(SELECT FROM slack_app_setups WHERE id=$1)
             ON CONFLICT DO NOTHING",
        )
        .bind(plan.id)
        .bind(&plan.label)
        .bind(plan.team_id)
        .bind(&r.service_url)
        .execute(&mut *tx)
        .await?;
        if new.rows_affected() == 1 {
            let linked=sqlx::query(
                "INSERT INTO matrix_ingress(connection_id,service_id,server_name,sender,room_id,audience,receiver_sha256,digest)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT DO NOTHING"
            ).bind(plan.id).bind(&r.service_id).bind(&r.server_name).bind(plan.sender())
             .bind(&plan.room_id).bind(&r.service_url).bind(&r.receiver_sha256).bind(digest).execute(&mut *tx).await?;
            if linked.rows_affected() != 1 {
                return Err(Error::Conflict(
                    "This Matrix service or room is already registered.",
                ));
            }
            log(
                &mut tx,
                who.id(),
                None,
                "matrix.configured",
                json!({"connection":plan.id,"digest":digest}),
            )
            .await?;
        } else {
            sqlx::query(
                "SELECT 1 FROM matrix_ingress m JOIN connections c ON c.id=m.connection_id
                 WHERE c.id=$1 AND c.enabled AND c.provider='matrix' AND c.team_id=$2 AND c.label=$3
                   AND c.endpoint=m.audience AND m.digest=$4 AND m.receiver_sha256=$5 AND m.retired_at IS NULL
                 FOR SHARE OF c,m")
                .bind(plan.id).bind(plan.team_id).bind(&plan.label).bind(digest).bind(&r.receiver_sha256)
                .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("Check the saved Matrix receiver."))?;
        }
        tx.commit().await?;
        Ok(checked)
    }
}
