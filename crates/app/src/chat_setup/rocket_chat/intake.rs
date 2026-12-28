use super::super::api::administrator;
use crate::api::ApiError;
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use openemployee_store::{Error, Store, rocket_chat::Plan};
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
        .route("/api/v1/chat-setup/rocket-chat/preview", post(preview))
        .route("/api/v1/chat-setup/rocket-chat", post(connect))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .route(
            "/api/v1/ingress/rocket-chat/{id}",
            post(receive).layer(DefaultBodyLimit::max(128 * 1024)),
        )
}

async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    input: Result<Json<Plan>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    administrator(&store, &headers).await?;
    let Json(plan) = input.map_err(|_| ApiError::BadInput("Check the Rocket.Chat settings."))?;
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
    input: Result<Json<Configure>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let who = administrator(&store, &headers).await?;
    let Json(data) = input.map_err(|_| ApiError::BadInput("Check the Rocket.Chat receiver."))?;
    Ok(Json(
        store
            .configure_rocket_chat(&who, &data.plan, &data.digest)
            .await?,
    ))
}

async fn receive(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let status = match store.rocket_chat_message(id, &body).await {
        Ok(()) => StatusCode::OK,
        Err(Error::Denied) => StatusCode::FORBIDDEN,
        Err(Error::Invalid(_)) => StatusCode::BAD_REQUEST,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE,
    };
    // Rocket.Chat treats an empty HTTP body as a failure, but can post a
    // response with text or attachments back into the shared channel.
    (status, Json(json!({})))
}
