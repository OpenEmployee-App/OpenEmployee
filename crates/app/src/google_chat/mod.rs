//! Google Chat Workspace add-ons only. The caller authenticates the transport
//! before parsing, then checks the employee and seat bindings transactionally.
use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use chrono::{DateTime, Utc};
use openemployee_store::{Error, Store};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

mod auth;
pub(crate) use auth::verify;
#[cfg(test)]
pub(crate) use auth::verify_with_jwks;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

pub(crate) struct Message {
    pub(crate) actor: String,
    pub(crate) conversation: String,
    pub(crate) id: String,
    pub(crate) text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Envelope {
    common_event_object: Common,
    chat: Chat,
    // Neither personal OAuth credentials nor identity assertions in the
    // body belong in the task. Google authenticates via the bearer header.
    #[serde(rename = "authorizationEventObject")]
    _authorization: Option<IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Common {
    host_app: String,
    #[serde(default)]
    form_inputs: BTreeMap<String, IgnoredAny>,
    #[serde(default)]
    parameters: BTreeMap<String, IgnoredAny>,
    #[serde(default)]
    invoked_function: String,
}

// The payload is a union, not a bag of optional trigger hints. In particular,
// interactionAdd also generates a separate message event.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Chat {
    user: Actor,
    event_time: DateTime<Utc>,
    space: Option<Space>,
    message_payload: Payload,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    message: Incoming,
    space: Option<Space>,
    #[serde(rename = "configCompleteRedirectUri")]
    _redirect: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Actor {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    domain_id: Option<String>,
    #[serde(default)]
    is_anonymous: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Space {
    name: String,
    space_type: Option<String>,
    single_user_bot_dm: Option<bool>,
    #[serde(rename = "type")]
    legacy_type: Option<String>,
    #[serde(default)]
    external_user_allowed: bool,
    customer: Option<String>,
}

#[derive(Deserialize)]
struct Thread {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Incoming {
    name: String,
    sender: Actor,
    text: String,
    space: Option<Space>,
    thread: Option<Thread>,
    argument_text: Option<String>,
    #[serde(default)]
    annotations: Vec<IgnoredAny>,
    #[serde(rename = "createTime")]
    _created: Option<DateTime<Utc>>,
    #[serde(rename = "formattedText")]
    _formatted: Option<String>,
    #[serde(rename = "threadReply")]
    _reply: Option<bool>,
    #[serde(rename = "markupSyntax")]
    _syntax: Option<String>,
    #[serde(rename = "retentionSettings")]
    _retention: Option<IgnoredAny>,
    #[serde(rename = "messageHistoryState")]
    _history: Option<String>,
}

fn component(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

fn dm(spaces: [Option<&Space>; 3]) -> Option<String> {
    // space.customer is not populated in DMs; authorize the user's domain.
    let name = &spaces[0].or(spaces[1])?.name;
    if !component(name.strip_prefix("spaces/")?) {
        return None;
    }
    let mut confirmed = false;
    for s in spaces.into_iter().flatten() {
        if &s.name != name
            || s.external_user_allowed
            || s.customer.is_some()
            || s.legacy_type.as_deref().is_some_and(|v| v != "DM")
            || s.space_type
                .as_deref()
                .is_some_and(|v| v != "DIRECT_MESSAGE")
            || s.single_user_bot_dm == Some(false)
        {
            return None;
        }
        confirmed |= s.space_type.is_some() && s.single_user_bot_dm == Some(true);
    }
    confirmed.then(|| name.clone())
}

pub(crate) fn parse(body: &[u8], domain: &str) -> Option<Message> {
    if body.len() > 128 * 1024 || !component(domain) {
        return None;
    }
    let envelope: Envelope = serde_json::from_slice(body).ok()?;
    let common = envelope.common_event_object;
    let chat = envelope.chat;
    let event = chat.message_payload;
    let msg = event.message;
    let age = Utc::now().signed_duration_since(chat.event_time);
    if common.host_app != "CHAT"
        || !common.form_inputs.is_empty()
        || !common.parameters.is_empty()
        || !common.invoked_function.is_empty()
        || age < chrono::Duration::seconds(-60)
        || age > chrono::Duration::minutes(10)
    {
        return None;
    }
    let user_id = chat.user.name.strip_prefix("users/")?;
    if !(1..=64).contains(&user_id.len())
        || !user_id.bytes().all(|v| v.is_ascii_digit())
        || chat.user.kind != "HUMAN"
        || chat.user.is_anonymous
        || chat.user.domain_id.as_deref() != Some(domain)
        || msg.sender.kind != "HUMAN"
        || msg.sender.is_anonymous
        || msg.sender.name != chat.user.name
        || msg.sender.domain_id.as_deref().is_some_and(|v| v != domain)
    {
        return None;
    }
    let conversation = dm([
        chat.space.as_ref(),
        event.space.as_ref(),
        msg.space.as_ref(),
    ])?;
    let short = msg
        .name
        .strip_prefix(&format!("{conversation}/messages/"))?;
    if short.len() > 256
        || !short.split('.').all(component)
        || !msg.annotations.is_empty()
        || msg.text.trim().is_empty()
        || msg.text.len() > 16_384
        || msg
            .text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
        || msg
            .argument_text
            .is_some_and(|v| v.trim() != msg.text.trim())
    {
        return None;
    }
    if let Some(thread) = msg.thread
        && !component(
            thread
                .name
                .strip_prefix(&format!("{conversation}/threads/"))?,
        )
    {
        return None;
    }
    Some(Message {
        actor: chat.user.name,
        conversation,
        id: msg.name,
        text: msg.text,
    })
}

pub(crate) fn acknowledgement() -> Value {
    json!({"hostAppDataAction":{"chatDataAction":{"createMessageAction":{
        "message":{"text":"Request received."}
    }}}})
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct FixtureKeys(Value);

pub(crate) async fn receive(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    #[cfg(test)] keys: Option<axum::Extension<FixtureKeys>>,
    body: Bytes,
) -> Result<Json<Value>, StatusCode> {
    let access = store.google_chat_access(id).await.map_err(status)?;
    let account = access.service_account();
    let verified = async { verify(&access.audience, &account, &headers).await };
    #[cfg(test)]
    let verified = async {
        match keys {
            Some(axum::Extension(FixtureKeys(jwks))) => {
                verify_with_jwks(&access.audience, &account, &headers, &jwks)
            }
            None => verified.await,
        }
    };
    if !verified.await {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let msg = parse(&body, &access.domain_id).ok_or(StatusCode::BAD_REQUEST)?;
    if msg.text.trim() == "openemployee connection" {
        // Only the sender's own identifiers from this verified personal DM.
        // No account lookup, task creation, or indication of an existing link.
        let text = format!(
            "Your Google Chat user: {}\nDirect message space: {}\nShare these IDs with your company administrator for setup. No access was granted.",
            msg.actor, msg.conversation
        );
        return Ok(Json(
            json!({"hostAppDataAction":{"chatDataAction":{"createMessageAction":{
                "message":{"text":text}
            }}}}),
        ));
    }
    store
        .intake_google_chat(&access, &msg.actor, &msg.conversation, &msg.id, &msg.text)
        .await
        .map_err(status)?;
    Ok(Json(acknowledgement()))
}

fn status(err: Error) -> StatusCode {
    match err {
        Error::NotFound | Error::Denied => StatusCode::FORBIDDEN,
        Error::Conflict(_) => StatusCode::CONFLICT,
        Error::Invalid(_) => StatusCode::BAD_REQUEST,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}
