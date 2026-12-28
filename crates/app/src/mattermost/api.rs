use super::Provider;
use crate::api::{ApiError, CredentialKey, actor};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::HeaderMap,
    routing::{get, post},
};
use openemployee_store::{Error, Store, mattermost::Plan};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

pub(crate) fn routes() -> Router<Store> {
    with_provider(Provider::new().ok())
}

pub(super) fn with_provider(provider: Option<Provider>) -> Router<Store> {
    Router::new()
        .route("/api/v1/chat-setup/mattermost", get(status).post(create))
        .route("/api/v1/chat-setup/mattermost/preview", post(preview))
        .route("/api/v1/chat-setup/mattermost/{id}/restart", post(restart))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(Extension(provider))
}

async fn status(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(
        json!({"items":store.mattermost_status(&who).await?,"credential_key":key.0.is_some()}),
    ))
}
async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(plan): Json<Plan>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    if !store.is_admin(&who).await? {
        return Err(Error::Denied.into());
    }
    Ok(Json(plan.preview()?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    plan: Plan,
    digest: String,
    bot_token: String,
}

async fn create(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Extension(provider): Extension<Option<Provider>>,
    body: Result<Json<Create>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    if !store.is_admin(&who).await? {
        return Err(Error::Denied.into());
    }
    let Json(Create {
        plan,
        digest,
        bot_token,
    }) = body.map_err(|_| Error::Invalid("Mattermost registration"))?;
    let token = Zeroizing::new(bot_token);
    plan.validate(&digest, &token)?;
    let key = key.0.ok_or(Error::Invalid("provider credential key"))?;
    let provider = provider.ok_or(Error::Conflict("Mattermost client unavailable."))?;
    let failed =
        |_| Error::Conflict("Could not verify the Mattermost bot and its active team membership.");
    provider
        .access(&plan, &token)
        .map_err(failed)?
        .identity()
        .await
        .map_err(failed)?;
    store
        .register_mattermost(&who, &plan, &digest, &token, &key)
        .await?;
    Ok(Json(json!({"connection":plan.id})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Restart {
    conversation: String,
    revision: i64,
    skip_backlog: bool,
}

async fn restart(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<Restart>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    if !body.skip_backlog {
        return Err(Error::Invalid("explicit new-message cutoff required").into());
    }
    store
        .restart_mattermost(&who, id, &body.conversation, body.revision)
        .await?;
    Ok(Json(json!({"connection":id,"restarted":true})))
}
