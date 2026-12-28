//! Webex bot DMs. A signed notification is a hint: only the verified bot's
//! message and person reads supply work. The caller must still check the
//! current employee/seat/DM binding and deduplicate the provider message ID.
use axum::http::HeaderMap;
use chrono::{DateTime, Utc};
use serde::{Deserialize, de::IgnoredAny};

mod api;
mod signature;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;
use api::Api;

#[derive(Clone, Copy)]
pub(crate) struct Binding<'a> {
    pub(crate) org_id: &'a str,
    pub(crate) bot_id: &'a str,
    pub(crate) webhook_id: &'a str,
}

pub(crate) struct Message {
    pub(crate) actor: String,
    pub(crate) conversation: String,
    pub(crate) id: String,
    pub(crate) text: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Signature,
    Invalid,
    Denied,
    Unavailable,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Notification {
    id: String,
    resource: String,
    event: String,
    created_by: String,
    actor_id: String,
    status: Option<String>,
    owned_by: Option<String>,
    data: Resource,
}

// Only a plain, unedited message is eligible. Never dereference any URL in a
// notification or response; use text from the authenticated read alone.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Resource {
    id: String,
    room_id: String,
    room_type: Option<String>,
    person_id: String,
    to_person_id: Option<String>,
    created: DateTime<Utc>,
    updated: Option<IgnoredAny>,
    deleted: Option<IgnoredAny>,
    #[serde(default)]
    is_deleted: bool,
    #[serde(default)]
    is_voice_clip: bool,
    #[serde(default)]
    files: Vec<IgnoredAny>,
    #[serde(default)]
    attachments: Vec<IgnoredAny>,
    text: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Person {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    org_id: Option<String>,
    status: Option<String>,
    login_enabled: Option<serde_json::Value>,
    invite_pending: Option<serde_json::Value>,
}

fn identifier(value: &str) -> bool {
    (1..=256).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl Resource {
    fn eligible(&self, bot: &str) -> bool {
        self.person_id != bot
            && self.to_person_id.as_deref().is_none_or(|id| id == bot)
            && self
                .room_type
                .as_deref()
                .is_none_or(|kind| kind == "direct")
            && self.updated.is_none()
            && self.deleted.is_none()
            && !self.is_deleted
            && self.files.is_empty()
            && self.attachments.is_empty()
            && !self.is_voice_clip
    }
}

fn notification(
    binding: Binding<'_>,
    secret: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Resource, Error> {
    if body.len() > 128 * 1024 {
        return Err(Error::Invalid);
    }
    signature::verify(headers, secret, body)?;
    let event: Notification = serde_json::from_slice(body).map_err(|_| Error::Invalid)?;
    let data = event.data;
    if ![
        binding.org_id,
        binding.bot_id,
        binding.webhook_id,
        &data.id,
        &data.room_id,
        &data.person_id,
    ]
    .into_iter()
    .all(identifier)
    {
        return Err(Error::Invalid);
    }
    let age = Utc::now().signed_duration_since(data.created);
    if event.id != binding.webhook_id
        || event.created_by != binding.bot_id
        || event.resource != "messages"
        || event.event != "created"
        || event.actor_id != data.person_id
        || !data.eligible(binding.bot_id)
        || event.status.as_deref().is_some_and(|v| v != "active")
        || event.owned_by.as_deref().is_some_and(|v| v != "creator")
        || age < chrono::Duration::seconds(-60)
        || age > chrono::Duration::minutes(10)
    {
        return Err(Error::Denied);
    }
    Ok(data)
}

async fn identity(api: &Api<'_>) -> Result<String, Error> {
    let me: Person = api.get("/people/me").await?;
    if me.kind != "bot" || !identifier(&me.id) {
        return Err(Error::Denied);
    }
    Ok(me.id)
}

pub(crate) async fn bot_id(token: &str) -> Result<String, Error> {
    identity(&Api::new(token)?).await
}

async fn read(api: &Api<'_>, binding: Binding<'_>, event: Resource) -> Result<Message, Error> {
    if identity(api).await? != binding.bot_id {
        return Err(Error::Denied);
    }
    let msg: Resource = api.get(&format!("/messages/{}", event.id)).await?;
    if msg.id != event.id
        || msg.room_id != event.room_id
        || msg.person_id != event.person_id
        || msg.created != event.created
        || msg.room_type.as_deref() != Some("direct")
        || !msg.eligible(binding.bot_id)
    {
        return Err(Error::Denied);
    }
    let text = msg.text.ok_or(Error::Denied)?;
    if text.trim().is_empty()
        || text.len() > 16_384
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(Error::Denied);
    }
    // Bot owners can have a different org. Presence and administrative account
    // flags are not generally available to a bot; never match by name or email.
    let actor: Person = api.get(&format!("/people/{}", msg.person_id)).await?;
    if actor.id != msg.person_id
        || actor.kind != "person"
        || actor.org_id.as_deref() != Some(binding.org_id)
        || actor.status.as_deref() == Some("pending")
        || actor
            .login_enabled
            .is_some_and(|v| v != true && v != "true")
        || actor
            .invite_pending
            .is_some_and(|v| v != false && v != "false")
    {
        return Err(Error::Denied);
    }
    Ok(Message {
        actor: actor.id,
        conversation: msg.room_id,
        id: msg.id,
        text,
    })
}

pub(crate) async fn verify(
    binding: Binding<'_>,
    token: &str,
    secret: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Message, Error> {
    let data = notification(binding, secret, headers, body)?;
    read(&Api::new(token)?, binding, data).await
}

#[cfg(test)]
pub(crate) async fn verify_at(
    binding: Binding<'_>,
    token: &str,
    secret: &str,
    headers: &HeaderMap,
    body: &[u8],
    base: &str,
) -> Result<Message, Error> {
    let data = notification(binding, secret, headers, body)?;
    read(&Api::fixture(token, base)?, binding, data).await
}

#[cfg(test)]
pub(crate) async fn bot_id_at(token: &str, base: &str) -> Result<String, Error> {
    identity(&Api::fixture(token, base)?).await
}
