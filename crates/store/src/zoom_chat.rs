//! Inbound Zoom Team Chat is not Zoom recording access. The encrypted signing
//! secret is usable only by this connection and never grants outbound access.
use crate::{
    Error, Human, IntakeReceipt, Keyring, Store,
    chat_routing::{admin, public_origin},
    work::log,
};
use openemployee_domain::{canonical_json, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: Uuid,
    pub label: String,
    pub origin: String,
    pub team_id: Option<Uuid>,
    pub account_id: String,
    pub bot_jid: String,
}

fn id(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

fn jid_local(value: &str) -> Option<&str> {
    value
        .strip_suffix("@xmpp.zoom.us")
        .filter(|local| id(local))
}

// Zoom's tutorial shows a mixed-case userId and lower-case JID. Accept only
// that form or the literal ID, never a case-folded actor lookup.
pub fn personal_pair(actor: &str, conversation: &str) -> bool {
    id(actor)
        && jid_local(conversation)
            .is_some_and(|name| name == actor || name == actor.to_ascii_lowercase())
}

pub fn endpoint(origin: &str, connection: Uuid) -> Result<String, Error> {
    if connection.is_nil() || !public_origin(origin) {
        return Err(Error::Invalid("Zoom Team Chat endpoint"));
    }
    Ok(format!("{origin}/api/v1/ingress/zoom-chat/{connection}"))
}

impl Plan {
    pub fn preview(&self) -> Result<Value, Error> {
        if self.team_id.is_some_and(|v| v.is_nil())
            || !id(&self.account_id)
            || jid_local(&self.bot_jid).is_none()
            || !(1..=80).contains(&self.label.chars().count())
            || self.label.trim() != self.label
            || self.label.chars().any(char::is_control)
        {
            return Err(Error::Invalid("Zoom Team Chat bot details"));
        }
        let review = json!({
            "plan":self,
            "audience":endpoint(&self.origin,self.id)?,
            "event":"bot_notification",
            "scope":"Linked employee direct messages only. No replies, history, or approvals.",
        });
        Ok(json!({"digest":sha256(&canonical_json(&review)),"review":review}))
    }
}

#[derive(sqlx::FromRow)]
struct Stored {
    connection_id: Uuid,
    account_id: String,
    bot_jid: String,
    digest: String,
    audience: String,
    team_id: Option<Uuid>,
    secret: Vec<u8>,
}

pub struct Access {
    stored: Stored,
    secret: Zeroizing<String>,
}

impl Access {
    pub fn bot_jid(&self) -> &str {
        &self.stored.bot_jid
    }
    pub fn account_id(&self) -> &str {
        &self.stored.account_id
    }
    pub fn secret(&self) -> &str {
        &self.secret
    }
}

impl Store {
    pub async fn configure_zoom_chat(
        &self,
        human: &Human,
        plan: &Plan,
        digest: &str,
        secret: &str,
        key: &Keyring,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        let preview = plan.preview()?;
        if preview["digest"] != digest {
            return Err(Error::Conflict(
                "Review the current Zoom Team Chat settings again.",
            ));
        }
        if !(16..=256).contains(&secret.len()) || !secret.bytes().all(|c| c.is_ascii_graphic()) {
            return Err(Error::Invalid("Zoom webhook secret"));
        }
        let encrypted = key.seal("zoom-chat-webhook", plan.id, secret)?;
        let inserted = sqlx::query(
            "INSERT INTO connections(id,label,provider,team_id,endpoint,secret)
             SELECT $1,$2,'zoom_chat',$3,'https://api.zoom.us/v2',$4
             WHERE ($3::uuid IS NULL OR EXISTS(SELECT 1 FROM teams WHERE id=$3))
               AND NOT EXISTS(SELECT 1 FROM slack_app_setups WHERE id=$1)
             ON CONFLICT DO NOTHING",
        )
        .bind(plan.id)
        .bind(&plan.label)
        .bind(plan.team_id)
        .bind(encrypted)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 1 {
            let saved = sqlx::query(
                "INSERT INTO zoom_chat_ingress(connection_id,account_id,bot_jid,audience,digest)
                 VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
            )
            .bind(plan.id)
            .bind(&plan.account_id)
            .bind(&plan.bot_jid)
            .bind(
                preview["review"]["audience"]
                    .as_str()
                    .ok_or(Error::Denied)?,
            )
            .bind(digest)
            .execute(&mut *tx)
            .await?;
            if saved.rows_affected() != 1 {
                return Err(Error::Conflict("This Zoom bot is already registered."));
            }
            log(
                &mut tx,
                human.id(),
                None,
                "zoom_chat.configured",
                json!({"connection":plan.id,"digest":digest}),
            )
            .await?;
        } else {
            let existing:Vec<u8>=sqlx::query_scalar(
                "SELECT c.secret FROM connections c JOIN zoom_chat_ingress i ON i.connection_id=c.id
                 WHERE c.id=$1 AND c.provider='zoom_chat' AND c.enabled AND c.secret IS NOT NULL
                   AND i.digest=$2 AND c.team_id IS NOT DISTINCT FROM $3 AND c.label=$4 FOR SHARE OF c,i")
                .bind(plan.id).bind(digest).bind(plan.team_id).bind(&plan.label)
                .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("Check the existing Zoom connection and team."))?;
            if key.open("zoom-chat-webhook", plan.id, &existing)?.as_str() != secret {
                return Err(Error::Conflict(
                    "This Zoom registration has different credentials.",
                ));
            }
        }
        tx.commit().await?;
        Ok(preview)
    }

    pub async fn zoom_chat_receiver(
        &self,
        connection: Uuid,
        key: &Keyring,
    ) -> Result<Access, Error> {
        let stored:Stored=sqlx::query_as(
            "SELECT i.*,c.secret,c.team_id FROM zoom_chat_ingress i JOIN connections c ON c.id=i.connection_id
             WHERE c.id=$1 AND c.provider='zoom_chat' AND c.enabled AND c.secret IS NOT NULL")
            .bind(connection).fetch_optional(&self.pool).await?.ok_or(Error::NotFound)?;
        let secret = key.open("zoom-chat-webhook", connection, &stored.secret)?;
        Ok(Access { stored, secret })
    }

    /// Call only with verified bot_notification data. Bind the authorization
    /// check to the exact credentials we authenticated, including on redelivery.
    pub async fn intake_zoom_chat(
        &self,
        access: &Access,
        actor: &str,
        conversation: &str,
        sent_at_ms: i64,
        text: &str,
    ) -> Result<IntakeReceipt, Error> {
        let app = &access.stored;
        if !personal_pair(actor, conversation)
            || conversation.eq_ignore_ascii_case(&app.bot_jid)
            || text.len() > 16_384
            || text.trim().is_empty()
            || text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
            || chrono::Utc::now().timestamp_millis().abs_diff(sent_at_ms) > 300_000
        {
            return Err(Error::Invalid("Zoom direct command"));
        }
        // bot_notification does not guarantee a provider message ID. Reject a
        // same-user millisecond collision with changed text rather than queue it.
        let event = format!("{actor}:{sent_at_ms}");
        let digest = sha256(&canonical_json(&json!([
            app.account_id,
            app.bot_jid,
            actor,
            conversation,
            sent_at_ms,
            text
        ])));
        let input = crate::chat_routing::direct::Message {
            provider: "zoom_chat",
            title: "Request from Zoom Team Chat",
            connection: app.connection_id,
            actor,
            conversation,
            event: &event,
            text,
            digest,
        };
        let mut tx = self.pool.begin().await?;
        input.lock(&mut tx).await?;
        let (seat,employee)=sqlx::query_as::<_,(Uuid,Uuid)>(
            "SELECT s.id,p.id FROM zoom_chat_direct_routes r
             JOIN zoom_chat_ingress i ON r.connection_id=i.connection_id
             JOIN connections c ON c.id=i.connection_id JOIN principals p ON p.id=r.employee_id
             JOIN seats s ON s.id=r.seat_id JOIN principals w ON w.id=s.principal_id
             WHERE c.id=$1 AND c.enabled AND c.provider='zoom_chat' AND c.secret=$2
               AND c.team_id IS NOT DISTINCT FROM $3 AND i.digest=$4 AND i.account_id=$5
               AND i.bot_jid=$6 AND i.audience=$7 AND r.external_actor=$8 AND r.conversation=$9
               AND floor(extract(epoch FROM r.linked_at)*1000) <= $10::bigint
               AND p.enabled AND p.kind IN ('employee','admin') AND w.enabled
               AND (c.team_id IS NULL OR c.team_id=s.team_id)
               AND (s.company_requests OR seat_request_granted(s.id,p.id)) FOR SHARE OF c,i,r,p,s,w")
            .bind(app.connection_id).bind(&app.secret).bind(app.team_id).bind(&app.digest)
            .bind(&app.account_id).bind(&app.bot_jid).bind(&app.audience).bind(actor).bind(conversation)
            .bind(sent_at_ms).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        input.save(tx, seat, employee).await
    }
}
