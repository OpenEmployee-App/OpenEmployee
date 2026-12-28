//! Signed bot commands only. No meeting transcript, OAuth grant, chat history,
//! message posting or approval surface is attached to this route.
use super::super::api::administrator;
use crate::api::{ApiError, CredentialKey};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use openemployee_store::{
    Error, Store,
    zoom_chat::{Plan, personal_pair},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use uuid::Uuid;
use zeroize::Zeroizing;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

pub(in crate::chat_setup) fn routes() -> Router<Store> {
    Router::new()
        .route("/api/v1/chat-setup/zoom/preview", post(preview))
        .route("/api/v1/chat-setup/zoom", post(connect))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .route(
            "/api/v1/ingress/zoom-chat/{id}",
            post(receive).layer(DefaultBodyLimit::max(128 * 1024)),
        )
}

async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    request: Result<Json<Plan>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    administrator(&store, &headers).await?;
    let Json(plan) = request.map_err(|_| ApiError::BadInput("Invalid Zoom Team Chat preview."))?;
    Ok(Json(plan.preview()?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Configure {
    plan: Plan,
    digest: String,
    webhook_secret: String,
}

async fn connect(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    headers: HeaderMap,
    request: Result<Json<Configure>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let who = administrator(&store, &headers).await?;
    let Json(data) =
        request.map_err(|_| ApiError::BadInput("Invalid Zoom Team Chat registration."))?;
    let secret = Zeroizing::new(data.webhook_secret);
    let key = key.0.as_deref().ok_or(ApiError::BadInput(
        "Configure the installation credential key first.",
    ))?;
    Ok(Json(
        store
            .configure_zoom_chat(&who, &data.plan, &data.digest, &secret, key)
            .await?,
    ))
}

fn one<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut fields = headers.get_all(name).iter();
    let first = fields.next()?.to_str().ok()?;
    fields.next().is_none().then_some(first)
}

fn verify(headers: &HeaderMap, body: &[u8], secret: &str, now: i64) -> Option<()> {
    let timestamp = one(headers, "x-zm-request-timestamp")?;
    let sent = timestamp.parse::<i64>().ok()?;
    if timestamp != sent.to_string() || now.div_euclid(1000).abs_diff(sent) > 300 {
        return None;
    }
    let signature = one(headers, "x-zm-signature")?.strip_prefix("v0=")?;
    if signature.len() != 64 {
        return None;
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(b"v0:");
    mac.update(timestamp.as_bytes());
    mac.update(b":");
    mac.update(body);
    mac.verify_slice(&hex::decode(signature).ok()?).ok()
}

#[derive(Deserialize)]
#[serde(tag = "event")]
enum Event {
    #[serde(rename = "endpoint.url_validation")]
    Challenge { payload: Challenge, event_ts: i64 },
    #[serde(rename = "bot_notification")]
    Command {
        payload: Box<Command>,
        event_ts: Option<i64>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Challenge {
    plain_token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Command {
    account_id: String,
    robot_jid: String,
    user_id: String,
    user_jid: String,
    to_jid: String,
    timestamp: i64,
    cmd: String,
    channel_name: Option<String>,
    user_status: Option<String>,
    // Documented metadata never establishes identity, audience or uniqueness.
    #[serde(rename = "name")]
    _name: Option<String>,
    #[serde(rename = "userName")]
    _user_name: Option<String>,
    #[serde(rename = "triggerId")]
    _trigger_id: Option<String>,
    #[serde(rename = "userMemberId")]
    _member_id: Option<String>,
}

impl Command {
    fn eligible(&self, account: &str, bot: &str, now: i64) -> bool {
        self.account_id == account
            && self.robot_jid == bot
            && self.user_jid == self.to_jid
            && !self.user_jid.eq_ignore_ascii_case(bot)
            && personal_pair(&self.user_id, &self.user_jid)
            && self.channel_name.as_deref().is_none_or(str::is_empty)
            && self
                .user_status
                .as_deref()
                .is_none_or(|status| status == "authorized")
            && now.abs_diff(self.timestamp) <= 300_000
    }
}

fn challenge(payload: Challenge, secret: &str) -> Result<Response, ApiError> {
    let token = payload.plain_token;
    if !(1..=256).contains(&token.len()) || !token.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(ApiError::BadInput("Invalid Zoom challenge."));
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|_| Error::Denied)?;
    mac.update(token.as_bytes());
    let tag = hex::encode(mac.finalize().into_bytes());
    Ok(Json(json!({"plainToken":token,"encryptedToken":tag})).into_response())
}

async fn receive(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let access = store
        .zoom_chat_receiver(id, key.0.as_deref().ok_or(Error::Denied)?)
        .await?;
    let now = Utc::now().timestamp_millis();
    if verify(&headers, &body, access.secret(), now).is_none() {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    let event: Event =
        serde_json::from_slice(&body).map_err(|_| ApiError::BadInput("Invalid Zoom event."))?;
    match event {
        Event::Challenge { payload, event_ts } if now.abs_diff(event_ts) <= 300_000 => {
            return challenge(payload, access.secret());
        }
        Event::Command { payload, event_ts }
            if event_ts.is_none_or(|ts| now.abs_diff(ts) <= 300_000)
                && payload.eligible(access.account_id(), access.bot_jid(), now) =>
        {
            let result = store
                .intake_zoom_chat(
                    &access,
                    &payload.user_id,
                    &payload.user_jid,
                    payload.timestamp,
                    &payload.cmd,
                )
                .await;
            match result {
                Ok(_) | Err(Error::Denied) => (),
                Err(error) => return Err(error.into()),
            }
        }
        // No user-visible result or hint about employee mappings in the ACK.
        _ => (),
    }
    Ok(StatusCode::OK.into_response())
}
