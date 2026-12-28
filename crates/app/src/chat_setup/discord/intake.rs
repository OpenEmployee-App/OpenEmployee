use super::super::api::administrator;
use crate::api::ApiError;
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use openemployee_store::{
    Error, Store,
    discord::{Plan, Reply},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

pub(in crate::chat_setup) fn routes() -> Router<Store> {
    Router::new()
        .route("/api/v1/chat-setup/discord/preview", post(preview))
        .route("/api/v1/chat-setup/discord", post(connect))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .route(
            "/api/v1/ingress/discord/{id}",
            post(receive).layer(DefaultBodyLimit::max(128 * 1024)),
        )
}

async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    request: Result<Json<Plan>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    administrator(&store, &headers).await?;
    let Json(plan) =
        request.map_err(|_| ApiError::BadInput("Check the Discord receiver details."))?;
    Ok(Json(plan.preview()?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Configure {
    plan: Plan,
    digest: String,
}

async fn connect(
    State(store): State<Store>,
    headers: HeaderMap,
    request: Result<Json<Configure>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let who = administrator(&store, &headers).await?;
    let Json(data) =
        request.map_err(|_| ApiError::BadInput("Check the reviewed Discord receiver."))?;
    Ok(Json(
        store
            .configure_discord(&who, &data.plan, &data.digest)
            .await?,
    ))
}

fn one<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut fields = headers.get_all(name).iter();
    let first = fields.next()?.to_str().ok()?;
    fields.next().is_none().then_some(first)
}

async fn receive(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let (Some(timestamp), Some(signature)) = (
        one(&headers, "x-signature-timestamp"),
        one(&headers, "x-signature-ed25519"),
    ) else {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    };
    let content = match store
        .discord_interaction(id, timestamp, signature, &body)
        .await
    {
        Ok(Reply::Pong) => return Ok(Json(json!({"type":1})).into_response()),
        Ok(Reply::Accepted) => "Your task was received.",
        Ok(Reply::Unavailable) => "This request is unavailable. Check your command and connection.",
        Err(Error::Denied) => return Ok(StatusCode::UNAUTHORIZED.into_response()),
        Err(error) => return Err(error.into()),
    };
    Ok(Json(
        json!({"type":4,"data":{"content":content,"flags":64,"allowed_mentions":{"parse":[]}}}),
    )
    .into_response())
}
