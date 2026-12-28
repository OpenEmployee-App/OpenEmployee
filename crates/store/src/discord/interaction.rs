use super::{snowflake, verifying_key};
use crate::{Error, Store, chat_routing::direct::Message};
use chrono::Utc;
use ed25519_dalek::Signature;
use openemployee_domain::{canonical_json, sha256};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::json;
use uuid::Uuid;

pub enum Reply {
    Pong,
    Accepted,
    Unavailable,
}

#[derive(sqlx::FromRow)]
struct Receiver {
    application_id: String,
    guild_id: String,
    command_id: String,
    public_key: Vec<u8>,
    team_id: Uuid,
    digest: String,
}

#[derive(Deserialize)]
struct Interaction {
    #[serde(rename = "type")]
    kind: u8,
    application_id: Option<String>,
    id: Option<String>,
    version: Option<u8>,
    context: Option<u8>,
    guild_id: Option<String>,
    channel_id: Option<String>,
    channel: Option<Channel>,
    member: Option<Member>,
    authorizing_integration_owners: Option<GuildInstall>,
    data: Option<Command>,
    token: Option<String>,
    message: Option<IgnoredAny>,
    user: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Channel {
    id: String,
    #[serde(rename = "type")]
    kind: u8,
    guild_id: Option<String>,
}

#[derive(Deserialize)]
struct Member {
    user: User,
    #[serde(default)]
    pending: bool,
}

#[derive(Deserialize)]
struct User {
    id: String,
    #[serde(default)]
    bot: bool,
    #[serde(default)]
    system: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GuildInstall {
    #[serde(rename = "0")]
    guild: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    id: String,
    guild_id: String,
    name: String,
    #[serde(rename = "type")]
    kind: u8,
    options: [Argument; 1],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Argument {
    name: String,
    #[serde(rename = "type")]
    kind: u8,
    value: String,
}

fn signed(app: &Receiver, timestamp: &str, signature: &str, body: &[u8]) -> bool {
    let Ok(sent) = timestamp.parse::<i64>() else {
        return false;
    };
    if timestamp != sent.to_string()
        || Utc::now().timestamp().abs_diff(sent) > 300
        || signature.len() != 128
        || body.len() > 128 * 1024
    {
        return false;
    }
    let Some(key) = verifying_key(&app.public_key) else {
        return false;
    };
    let Ok(bytes) = hex::decode(signature) else {
        return false;
    };
    let Ok(signature) = Signature::from_slice(&bytes) else {
        return false;
    };
    let mut message = timestamp.as_bytes().to_vec();
    message.extend_from_slice(body);
    key.verify_strict(&message, &signature).is_ok()
}

impl Interaction {
    fn request<'a>(&'a self, app: &Receiver, connection: Uuid) -> Option<(Message<'a>, i64)> {
        let actor = self.member.as_ref()?;
        let channel = self.channel.as_ref()?;
        let command = self.data.as_ref()?;
        let [argument] = &command.options;
        let text = argument.value.as_str();
        let event = self.id.as_deref()?;
        if self.kind != 2
            || self.version != Some(1)
            || self.context != Some(0)
            || self.application_id.as_ref()? != &app.application_id
            || self.guild_id.as_ref()? != &app.guild_id
            || self.authorizing_integration_owners.as_ref()?.guild != app.guild_id
            || !snowflake(event)
            || !snowflake(&actor.user.id)
            || !snowflake(&channel.id)
            || actor.pending
            || actor.user.bot
            || actor.user.system
            || actor.user.id == app.application_id
            || self.user.is_some()
            || self.message.is_some()
            || channel.kind != 0
            || self.channel_id.as_ref()? != &channel.id
            || channel
                .guild_id
                .as_ref()
                .is_some_and(|guild| guild != &app.guild_id)
            || command.id != app.command_id
            || command.guild_id != app.guild_id
            || command.kind != 1
            || command.name != "openemployee"
            || argument.kind != 3
            || argument.name != "request"
            || text.trim().is_empty()
            || text.len() > 4096
            || text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
            || self
                .token
                .as_deref()
                .is_some_and(|token| !token.is_empty() && text.contains(token))
        {
            return None;
        }
        // A fresh transport signature on a retry must not give an older
        // command the authority of a newly created employee mapping.
        let issued_ms = (event.parse::<u64>().ok()? >> 22) as i64 + 1_420_070_400_000;
        let digest = sha256(&canonical_json(&json!([
            app.application_id,
            app.guild_id,
            app.command_id,
            event,
            actor.user.id,
            channel.id,
            text
        ])));
        Some((
            Message {
                provider: "discord",
                title: "Request from Discord",
                connection,
                event,
                actor: &actor.user.id,
                conversation: &channel.id,
                text,
                digest,
            },
            issued_ms,
        ))
    }
}

impl Store {
    pub async fn discord_interaction(
        &self,
        connection: Uuid,
        timestamp: &str,
        signature: &str,
        body: &[u8],
    ) -> Result<Reply, Error> {
        let app: Receiver = sqlx::query_as(
            "SELECT d.*,c.team_id FROM discord_ingress d JOIN connections c ON c.id=d.connection_id
             WHERE d.connection_id=$1 AND c.provider='discord' AND c.enabled AND c.team_id IS NOT NULL",
        )
        .bind(connection)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(Error::Denied)?;
        if !signed(&app, timestamp, signature, body) {
            return Err(Error::Denied);
        }
        let Ok(event) = serde_json::from_slice::<Interaction>(body) else {
            return Ok(Reply::Unavailable);
        };
        if event.kind == 1
            && event.data.is_none()
            && event
                .application_id
                .as_ref()
                .is_none_or(|id| id == &app.application_id)
        {
            return Ok(Reply::Pong);
        }
        let Some((message, issued)) = event.request(&app, connection) else {
            return Ok(Reply::Unavailable);
        };
        let mut tx = self.pool.begin().await?;
        message.lock(&mut tx).await?;
        let target:Option<(Uuid,Uuid)> = sqlx::query_as(
            "SELECT s.id,p.id FROM discord_command_routes r
             JOIN discord_ingress d ON d.connection_id=r.connection_id
             JOIN connections c ON c.id=d.connection_id
             JOIN principals p ON p.id=r.employee_id
             JOIN seats s ON s.id=r.seat_id AND s.team_id=c.team_id
             JOIN principals w ON w.id=s.principal_id
             WHERE c.id=$1 AND c.enabled AND c.provider='discord' AND c.team_id=$2
               AND d.application_id=$3 AND d.guild_id=$4 AND d.command_id=$5
               AND d.public_key=$6 AND d.digest=$7 AND r.external_actor=$8 AND r.conversation=$9
               AND floor(extract(epoch FROM r.linked_at)*1000)<=$10::bigint
               AND $10::bigint BETWEEN extract(epoch FROM clock_timestamp())*1000-300000
                                  AND extract(epoch FROM clock_timestamp())*1000+5000
               AND p.enabled AND p.kind IN ('employee','admin') AND w.enabled
               AND (s.company_requests OR seat_request_granted(s.id,p.id)) FOR SHARE OF c,d,r,p,s,w",
        )
        .bind(connection).bind(app.team_id).bind(&app.application_id).bind(&app.guild_id)
        .bind(&app.command_id).bind(&app.public_key).bind(&app.digest)
        .bind(message.actor).bind(message.conversation).bind(issued)
        .fetch_optional(&mut *tx).await?;
        let Some((seat, employee)) = target else {
            return Ok(Reply::Unavailable);
        };
        match message.save(tx, seat, employee).await {
            Ok(_) => Ok(Reply::Accepted),
            Err(Error::Conflict(_)) => Ok(Reply::Unavailable),
            Err(error) => Err(error),
        }
    }
}
