use super::super::api::administrator;
use crate::api::ApiError;
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use openemployee_store::{Error, Store, cliq::Plan};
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
        .route("/api/v1/chat-setup/zoho-cliq/preview", post(preview))
        .route("/api/v1/chat-setup/zoho-cliq", post(connect))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .route(
            "/api/v1/ingress/zoho-cliq/{id}",
            post(receive).layer(DefaultBodyLimit::max(128 * 1024)),
        )
}

async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    input: Result<Json<Plan>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    administrator(&store, &headers).await?;
    let Json(plan) = input.map_err(|_| ApiError::BadInput("Check the Zoho Cliq settings."))?;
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
    let Json(data) = input.map_err(|_| ApiError::BadInput("Check the Zoho Cliq receiver."))?;
    Ok(Json(
        store.configure_cliq(&who, &data.plan, &data.digest).await?,
    ))
}

async fn receive(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let mut signatures = headers.get_all("x-cliq-signature").iter();
    let Some(signature) = signatures
        .next()
        .and_then(|s| s.to_str().ok())
        .filter(|_| signatures.next().is_none())
    else {
        return (StatusCode::UNAUTHORIZED, Json(json!({})));
    };
    let status = match store.cliq_invocation(id, signature, &body).await {
        Ok(()) => StatusCode::OK,
        Err(Error::Denied) => StatusCode::UNAUTHORIZED,
        Err(Error::Invalid(_)) => StatusCode::BAD_REQUEST,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE,
    };
    (status, Json(json!({})))
}
