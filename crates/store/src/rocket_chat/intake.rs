use super::{TRIGGER, valid_id, valid_token};
use crate::{Error, Store, chat_routing::direct::Message};
use chrono::{DateTime, Utc};
use openemployee_domain::{canonical_json, sha256};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

// Rocket.Chat 9.1 sendMessage without scripts. File and membership events
// have other fields; never take an actor or command from nested content.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Event<'a> {
    token: &'a str,
    #[serde(rename = "siteUrl")]
    server: &'a str,
    channel_id: &'a str,
    #[serde(rename = "channel_name")]
    _channel_name: String,
    user_id: &'a str,
    #[serde(rename = "user_name")]
    _user_name: String,
    message_id: &'a str,
    timestamp: DateTime<Utc>,
    trigger_word: String,
    text: String,
    bot: bool,
    #[serde(default, rename = "isEdited")]
    edited: bool,
    alias: Option<String>,
    tmid: Option<String>,
}

impl Store {
    pub async fn rocket_chat_message(&self, connection: Uuid, body: &[u8]) -> Result<(), Error> {
        if body.len() > 128 * 1024 {
            return Err(Error::Invalid("Rocket.Chat payload"));
        }
        let event: Event<'_> =
            serde_json::from_slice(body).map_err(|_| Error::Invalid("Rocket.Chat payload"))?;
        if !valid_token(event.token) {
            return Err(Error::Denied);
        }
        let mut tx = self.pool.begin().await?;
        let (server,channel,post_as,team):(String,String,String,Uuid)=sqlx::query_as(
            "SELECT r.server_origin,r.channel_id,r.post_as_id,c.team_id
             FROM rocket_chat_ingress r JOIN connections c ON c.id=r.connection_id
             WHERE r.connection_id=$1 AND r.token_sha256=$2 AND r.retired_at IS NULL
               AND c.provider='rocket_chat' AND c.enabled AND c.endpoint=r.server_origin AND c.team_id IS NOT NULL
             FOR SHARE OF c,r"
        ).bind(connection).bind(sha256(event.token.as_bytes())).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let origin = event.server.strip_suffix('/').unwrap_or(event.server);
        if origin != server
            || event.channel_id != channel
            || !valid_id(event.message_id)
            || !valid_id(event.user_id)
            || [event.user_id, event.message_id]
                .iter()
                .any(|s| s.contains(event.token))
        {
            return Ok(());
        }
        let first = sqlx::query(
            "INSERT INTO rocket_chat_messages(server_origin,channel_id,message_id)
             VALUES($1,$2,$3) ON CONFLICT DO NOTHING",
        )
        .bind(origin)
        .bind(&channel)
        .bind(event.message_id)
        .execute(&mut *tx)
        .await?;
        // Consume even a denied event so a late retry cannot borrow a new
        // grant or link. Only eligible requests retain the command body.
        let request = event
            .text
            .strip_prefix(TRIGGER)
            .and_then(|v| v.strip_prefix(' '))
            .map(str::trim);
        if first.rows_affected() == 1
            && event.trigger_word == TRIGGER
            && !event.bot
            && !event.edited
            && event.alias.is_none()
            && event.tmid.is_none()
            && event.user_id != post_as
            && event.user_id != channel
            && let Some(text) = request
            && !text.is_empty()
            && text.len() <= 4096
            && !text.contains(event.token)
            && !text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            let sent = event.timestamp.timestamp_millis();
            let msg = Message {
                provider: "rocket_chat",
                title: "Request from Rocket.Chat",
                connection,
                actor: event.user_id,
                conversation: &channel,
                event: event.message_id,
                text,
                digest: sha256(&canonical_json(&json!([
                    origin,
                    channel,
                    event.user_id,
                    event.message_id,
                    sent,
                    text
                ]))),
            };
            msg.lock(&mut tx).await?;
            let target: Option<(Uuid, Uuid)> = sqlx::query_as(
                "SELECT s.id,p.id FROM rocket_chat_routes r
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
            .bind(connection)
            .bind(event.user_id)
            .bind(&channel)
            .bind(team)
            .bind(sent)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some((seat, employee)) = target {
                msg.stage(&mut tx, seat, employee).await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }
}
