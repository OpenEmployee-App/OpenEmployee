use super::{employee, identifier};
use crate::{Error, Store, chat_routing::direct::Message, work::Tx};
use openemployee_domain::{canonical_json, sha256};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(sqlx::FromRow)]
struct Ingress {
    connection_id: Uuid,
    server_name: String,
    room_id: String,
    sender: String,
    team_id: Uuid,
}

#[derive(Deserialize)]
struct Transaction {
    events: Vec<Value>,
}

#[derive(Deserialize)]
struct Ping {
    transaction_id: Option<String>,
}

fn event_id(raw: &str) -> bool {
    (2..=255).contains(&raw.len())
        && raw.starts_with('$')
        && raw.bytes().all(|b| b.is_ascii_graphic())
}

impl Ingress {
    async fn stage(&self, tx: &mut Tx<'_>, event: &Value, token: &str) -> Result<(), Error> {
        if event["room_id"] != self.room_id {
            return Ok(());
        }
        let content = &event["content"];
        // Never treat a state event or a replacement/quoted reply as a new
        // employee command, even if its fallback body starts with the prefix.
        if event["type"] != "m.room.message"
            || event.get("state_key").is_some()
            || event["unsigned"].get("redacted_because").is_some()
            || content["msgtype"] != "m.text"
            || ["format", "formatted_body", "m.relates_to", "m.new_content"]
                .iter()
                .any(|key| content.get(*key).is_some())
        {
            return Ok(());
        }
        let (Some(id), Some(actor), Some(sent), Some(text)) = (
            event["event_id"].as_str().filter(|v| event_id(v)),
            event["sender"].as_str(),
            event["origin_server_ts"].as_i64(),
            content["body"]
                .as_str()
                .and_then(|v| v.strip_prefix("!openemployee "))
                .map(str::trim),
        ) else {
            return Ok(());
        };
        if !employee(actor, &self.server_name)
            || actor == self.sender
            || text.is_empty()
            || text.len() > 4096
            || text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
            || [id, actor, text].iter().any(|v| v.contains(token))
        {
            return Ok(());
        }
        // Do not retain unrelated room traffic, message text or profile
        // details in the replay journal. Refusals are final for this event.
        let first=sqlx::query("INSERT INTO matrix_command_events(connection_id,event_id) VALUES($1,$2) ON CONFLICT DO NOTHING")
            .bind(self.connection_id).bind(id).execute(&mut **tx).await?;
        if first.rows_affected() == 0 {
            return Ok(());
        }
        let msg = Message {
            provider: "matrix",
            title: "Request from Matrix",
            connection: self.connection_id,
            actor,
            conversation: &self.room_id,
            event: id,
            text,
            digest: sha256(&canonical_json(&json!([
                self.server_name,
                self.room_id,
                actor,
                id,
                sent,
                text
            ]))),
        };
        msg.lock(tx).await?;
        let recipient: Option<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT s.id,p.id FROM matrix_command_routes r
             JOIN principals p ON p.id=r.employee_id
             JOIN seats s ON s.id=r.seat_id AND s.team_id=$4
             JOIN principals w ON w.id=s.principal_id
             WHERE r.connection_id=$1 AND r.external_actor=$2 AND r.conversation=$3
               AND p.enabled AND p.kind IN ('employee','admin') AND w.enabled
               AND (s.company_requests OR seat_request_granted(s.id,p.id))
               AND floor(extract(epoch FROM r.linked_at)*1000)<=$5::bigint
               AND $5::bigint BETWEEN extract(epoch FROM clock_timestamp())*1000-300000
                                  AND extract(epoch FROM clock_timestamp())*1000+5000
             FOR SHARE OF r,p,s,w",
        )
        .bind(self.connection_id)
        .bind(actor)
        .bind(&self.room_id)
        .bind(self.team_id)
        .bind(sent)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some((seat, person)) = recipient {
            msg.stage(tx, seat, person).await?;
        }
        Ok(())
    }
}

impl Store {
    /// A ping or an entire application-service transaction. Nothing is
    /// acknowledged before committing every admitted event and the journal.
    pub async fn matrix_delivery(
        &self,
        service: &str,
        token: &str,
        txn: Option<&str>,
        body: &[u8],
    ) -> Result<(), Error> {
        if !identifier(service)
            || token.len() != 64
            || !token
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(Error::Denied);
        }
        let mut tx = self.pool.begin().await?;
        let ingress:Ingress=sqlx::query_as(
            "SELECT m.connection_id,m.server_name,m.room_id,m.sender,c.team_id
             FROM matrix_ingress m JOIN connections c ON c.id=m.connection_id
             WHERE m.service_id=$1 AND m.receiver_sha256=$2 AND m.retired_at IS NULL
               AND c.provider='matrix' AND c.enabled AND c.team_id IS NOT NULL AND c.endpoint=m.audience
             FOR UPDATE OF m FOR SHARE OF c"
        ).bind(service).bind(sha256(token.as_bytes())).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let Some(txn) = txn else {
            let ping: Ping =
                serde_json::from_slice(body).map_err(|_| Error::Invalid("Matrix ping"))?;
            if ping.transaction_id.is_some_and(|v| v.len() > 255) {
                return Err(Error::Invalid("Matrix ping"));
            }
            tx.commit().await?;
            return Ok(());
        };
        if txn.is_empty()
            || txn.len() > 255
            || !txn.bytes().all(|b| b.is_ascii_graphic())
            || txn.contains(token)
            || body.len() > 4 * 1024 * 1024
        {
            return Err(Error::Invalid("Matrix transaction"));
        }
        let mut batch: Transaction =
            serde_json::from_slice(body).map_err(|_| Error::Invalid("Matrix transaction"))?;
        if batch.events.len() > 1000 {
            return Err(Error::Invalid("Matrix event count"));
        }
        for event in &mut batch.events {
            // Delivery age may be recalculated after a lost acknowledgement.
            if let Some(record) = event.as_object_mut()
                && let Some(fields) = record.get_mut("unsigned").and_then(Value::as_object_mut)
            {
                fields.remove("age");
                if fields.is_empty() {
                    record.remove("unsigned");
                }
            }
        }
        let events = Value::Array(batch.events);
        let digest = sha256(&canonical_json(&events));
        let previous: Option<String> = sqlx::query_scalar(
            "SELECT digest FROM matrix_transactions WHERE connection_id=$1 AND transaction_id=$2",
        )
        .bind(ingress.connection_id)
        .bind(txn)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(saved) = previous {
            if digest != saved {
                return Err(Error::Conflict("Matrix transaction changed"));
            }
        } else {
            for event in events.as_array().expect("transaction array") {
                ingress.stage(&mut tx, event, token).await?;
            }
            sqlx::query("INSERT INTO matrix_transactions(connection_id,transaction_id,digest) VALUES($1,$2,$3)")
                .bind(ingress.connection_id).bind(txn).bind(digest).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
