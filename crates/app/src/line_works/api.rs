use super::transport;
use crate::api::{ApiError, CredentialKey, actor};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use openemployee_store::{Error, Human, Keyring, Store, line_works::Plan};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

pub(crate) fn routes() -> Router<Store> {
    Router::new()
        .route("/api/v1/chat-setup/line-works", get(status).post(configure))
        .route("/api/v1/chat-setup/line-works/preview", post(preview))
        .route("/api/v1/chat-setup/line-works/{id}/reader", post(renew))
        .route("/api/v1/ingress/line-works/{id}", post(receive))
        .layer(DefaultBodyLimit::max(32 * 1024))
}

async fn admin(store: &Store, headers: &HeaderMap) -> Result<Human, ApiError> {
    let user = actor(store, headers).await?;
    if !store.is_admin(&user).await? {
        return Err(Error::Denied.into());
    }
    Ok(user)
}

fn required(key: &CredentialKey) -> Result<&Keyring, ApiError> {
    key.0.as_deref().ok_or(ApiError::BadInput(
        "Configure the installation credential key first.",
    ))
}

async fn status(State(store): State<Store>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let user = admin(&store, &headers).await?;
    Ok(Json(json!({"items":store.line_works_status(&user).await?})))
}

async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    request: Result<Json<Plan>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    admin(&store, &headers).await?;
    let Json(plan) = request.map_err(|_| ApiError::BadInput("Invalid LINE WORKS settings."))?;
    Ok(Json(plan.preview()?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Setup {
    plan: Plan,
    digest: String,
    bot_secret: String,
    read_token: String,
}

async fn configure(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    headers: HeaderMap,
    request: Result<Json<Setup>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let user = admin(&store, &headers).await?;
    let Json(input) =
        request.map_err(|_| ApiError::BadInput("Invalid LINE WORKS registration."))?;
    let (secret, reader) = (
        Zeroizing::new(input.bot_secret),
        Zeroizing::new(input.read_token),
    );
    let review = store
        .configure_line_works(
            &user,
            &input.plan,
            &input.digest,
            (&secret, &reader),
            required(&key)?,
        )
        .await?;
    Ok(Json(review))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Renewal {
    revision: i64,
    read_token: String,
}

async fn renew(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    headers: HeaderMap,
    request: Result<Json<Renewal>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let user = admin(&store, &headers).await?;
    let Json(input) =
        request.map_err(|_| ApiError::BadInput("Invalid LINE WORKS token renewal."))?;
    let token = Zeroizing::new(input.read_token);
    let revision = store
        .renew_line_works_reader(&user, id, input.revision, &token, required(&key)?)
        .await?;
    Ok(Json(json!({"revision":revision})))
}

async fn receive(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let key = key.0.as_deref().ok_or(Error::Denied)?;
    let access = store.line_works_receiver(id, key).await?;
    let Some(message) = transport::authenticate(
        &headers,
        &body,
        access.signing_secret(),
        access.bot_id,
        access.domain_id,
        chrono::Utc::now(),
    ) else {
        return Ok(StatusCode::UNAUTHORIZED);
    };
    match store
        .stage_line_works(
            &access,
            &message.actor,
            message.issued_ms,
            &message.text,
            key,
        )
        .await
    {
        // No externally visible lookup of an employee, route or prior event.
        Ok(()) | Err(Error::Denied | Error::Conflict(_)) => Ok(StatusCode::OK),
        Err(error) => Err(error.into()),
    }
}
