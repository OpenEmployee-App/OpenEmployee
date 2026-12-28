//! Webex bot setup and verified employee direct messages. No outbound chat.
use super::api::administrator;
use crate::{
    api::{ApiError, CredentialKey, actor},
    webex::{self, Binding},
};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use openemployee_store::{
    Error, Keyring, Store,
    webex::{Access, Outcome, Plan},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

mod provider;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

#[derive(Clone, Default)]
pub(super) struct Service {
    #[cfg(test)]
    fixture: Option<String>,
}

pub(super) fn routes(service: Service) -> Router<Store> {
    Router::new()
        .route("/api/v1/chat-setup/webex", get(list).post(create))
        .route("/api/v1/chat-setup/webex/identity", post(identity))
        .route("/api/v1/chat-setup/webex/preview", post(preview))
        .route("/api/v1/chat-setup/webex/{id}/reconcile", post(reconcile))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .route(
            "/api/v1/ingress/webex/{id}",
            post(receive).layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .layer(Extension(service))
}

impl Service {
    async fn bot(&self, token: &str) -> Result<String, ApiError> {
        let failed = |_| {
            Error::Conflict("Could not confirm a Webex bot identity. Check the bot token.").into()
        };
        #[cfg(test)]
        if let Some(base) = &self.fixture {
            return webex::bot_id_at(token, base).await.map_err(failed);
        }
        webex::bot_id(token).await.map_err(failed)
    }

    async fn subscription(
        &self,
        token: &str,
        plan: &Plan,
        secret: &str,
        recover: bool,
    ) -> Result<String, provider::Failure> {
        let expected = provider::Expected {
            name: &plan.name(),
            target_url: &plan.target(),
            secret,
        };
        #[cfg(test)]
        if let Some(base) = &self.fixture {
            return if recover {
                provider::reconcile_at(token, &expected, base).await
            } else {
                provider::register_at(token, &expected, base).await
            };
        }
        if recover {
            provider::reconcile(token, &expected).await
        } else {
            provider::register(token, &expected).await
        }
    }

    async fn message(
        &self,
        access: &Access,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<webex::Message, webex::Error> {
        let binding = Binding {
            org_id: &access.plan.org_id,
            bot_id: &access.plan.bot_id,
            webhook_id: access.webhook_id.as_deref().ok_or(webex::Error::Denied)?,
        };
        #[cfg(test)]
        if let Some(base) = &self.fixture {
            return webex::verify_at(binding, &access.token, &access.secret, headers, body, base)
                .await;
        }
        webex::verify(binding, &access.token, &access.secret, headers, body).await
    }
}

async fn list(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(
        json!({"items":store.webex_setups(&who).await?,"credential_key":key.0.is_some()}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    bot_token: String,
}

async fn identity(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(client): Extension<Service>,
    request: Result<Json<Lookup>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    administrator(&store, &headers).await?;
    let Json(data) = request.map_err(|_| ApiError::BadInput("Invalid Webex identity request."))?;
    let token = Zeroizing::new(data.bot_token);
    let id = client.bot(&token).await?;
    Ok(Json(json!({"bot_id":id})))
}

async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(plan): Json<Plan>,
) -> Result<Json<Value>, ApiError> {
    administrator(&store, &headers).await?;
    Ok(Json(plan.preview()?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    plan: Plan,
    digest: String,
    bot_token: String,
}

fn required(key: &CredentialKey) -> Result<&Keyring, ApiError> {
    key.0.as_deref().ok_or(ApiError::BadInput(
        "Configure the installation credential key first.",
    ))
}

const UNCONFIRMED: &str = "Webex registration unconfirmed. Check the existing webhook without submitting another creation request.";

async fn reconcile(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Extension(client): Extension<Service>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = administrator(&store, &headers).await?;
    let access = store.webex_recovery(&who, id, required(&key)?).await?;
    if client.bot(&access.token).await? != access.plan.bot_id {
        return Err(Error::Conflict(UNCONFIRMED).into());
    }
    let hook = client
        .subscription(&access.token, &access.plan, &access.secret, true)
        .await
        .map_err(|_| Error::Conflict(UNCONFIRMED))?;
    let preview = access.plan.preview()?;
    let digest = preview["digest"].as_str().ok_or(Error::Denied)?;
    store
        .finish_webex(&who, id, digest, Outcome::Confirmed(&hook))
        .await?;
    Ok(Json(json!({"connection":id})))
}

async fn receive(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    Extension(client): Extension<Service>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let access = store.webex_receiver(id, required(&key)?).await?;
    let msg = match client.message(&access, &headers, &body).await {
        Ok(msg) => msg,
        Err(webex::Error::Signature) => return Ok(StatusCode::UNAUTHORIZED),
        Err(webex::Error::Invalid) => return Ok(StatusCode::BAD_REQUEST),
        Err(webex::Error::Unavailable) => return Ok(StatusCode::SERVICE_UNAVAILABLE),
        // An authentic, ineligible event does not need another delivery.
        Err(webex::Error::Denied) => return Ok(StatusCode::NO_CONTENT),
    };
    match store
        .intake_webex(&access, &msg.actor, &msg.conversation, &msg.id, &msg.text)
        .await
    {
        Ok(_) | Err(Error::Denied) => Ok(StatusCode::NO_CONTENT),
        Err(e) => Err(e.into()),
    }
}

async fn create(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Extension(client): Extension<Service>,
    request: Result<Json<Create>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let who = administrator(&store, &headers).await?;
    let Json(request) =
        request.map_err(|_| ApiError::BadInput("Invalid Webex registration request."))?;
    let token = Zeroizing::new(request.bot_token);
    let key = required(&key)?;
    let plan = request.plan;
    let digest = &request.digest;
    if plan.preview()?["digest"] != *digest {
        return Err(Error::Conflict("Review the Webex connection again.").into());
    }
    if client.bot(&token).await? != plan.bot_id {
        return Err(Error::Conflict("The token belongs to a different bot.").into());
    }
    if let Some(secret) = store
        .reserve_webex(&who, &plan, digest, &token, key)
        .await?
    {
        let result = client.subscription(&token, &plan, &secret, false).await;
        let outcome = match &result {
            Ok(id) => Outcome::Confirmed(id),
            Err(provider::Failure::Unconfirmed) => Outcome::Uncertain,
            Err(_) => Outcome::RejectedBeforePost,
        };
        store.finish_webex(&who, plan.id, digest, outcome).await?;
        if let Err(err) = result {
            return Err(Error::Conflict(match err {
                provider::Failure::Unconfirmed => UNCONFIRMED,
                provider::Failure::Conflict => {
                    "Check the existing Webex webhook. No webhook was created."
                }
                _ => "Could not check Webex settings. No creation request was sent.",
            })
            .into());
        }
    }
    Ok(Json(json!({"connection":plan.id})))
}
