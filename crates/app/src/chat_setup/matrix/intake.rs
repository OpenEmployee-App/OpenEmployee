use super::super::api::administrator;
use crate::api::ApiError;
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, RawQuery, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{post, put},
};
use openemployee_store::{Error, Store, matrix::Plan};
use serde::Deserialize;
use serde_json::{Value, json};

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

pub(in crate::chat_setup) fn routes() -> Router<Store> {
    Router::new()
        .route("/api/v1/chat-setup/matrix/preview", post(preview))
        .route("/api/v1/chat-setup/matrix", post(connect))
        .route(
            "/api/v1/ingress/matrix/{service}/_matrix/app/v1/ping",
            post(ping),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
        .route(
            "/api/v1/ingress/matrix/{service}/_matrix/app/v1/transactions/{txn}",
            put(receive).layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
        )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Configure {
    plan: Plan,
    digest: String,
}

async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    request: Result<Json<Plan>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    administrator(&store, &headers).await?;
    let Json(plan) = request.map_err(|_| ApiError::BadInput("Check the Matrix room details."))?;
    Ok(Json(plan.preview()?))
}

async fn connect(
    State(store): State<Store>,
    headers: HeaderMap,
    request: Result<Json<Configure>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let who = administrator(&store, &headers).await?;
    let Json(data) = request.map_err(|_| ApiError::BadInput("Check the reviewed Matrix room."))?;
    Ok(Json(
        store
            .configure_matrix(&who, &data.plan, &data.digest)
            .await?,
    ))
}

async fn ping(
    State(store): State<Store>,
    Path(service): Path<String>,
    headers: HeaderMap,
    query: RawQuery,
    body: Bytes,
) -> Response {
    deliver(&store, &service, None, &headers, query, &body).await
}

async fn receive(
    State(store): State<Store>,
    Path((service, txn)): Path<(String, String)>,
    headers: HeaderMap,
    query: RawQuery,
    body: Bytes,
) -> Response {
    deliver(&store, &service, Some(&txn), &headers, query, &body).await
}

fn bearer(headers: &HeaderMap, query: RawQuery) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let token = values.next()?.to_str().ok()?.strip_prefix("Bearer ")?;
    if values.next().is_some()
        || query
            .0
            .is_some_and(|q| q.strip_prefix("access_token=") != Some(token))
    {
        return None;
    }
    Some(token)
}

async fn deliver(
    store: &Store,
    service: &str,
    txn: Option<&str>,
    headers: &HeaderMap,
    query: RawQuery,
    body: &[u8],
) -> Response {
    let result = if let Some(token) = bearer(headers, query) {
        store.matrix_delivery(service, token, txn, body).await
    } else {
        Err(Error::Denied)
    };
    let (status, code) = match result {
        Ok(()) => return Json(json!({})).into_response(),
        Err(Error::Denied) => (StatusCode::FORBIDDEN, "M_FORBIDDEN"),
        Err(Error::Invalid(_) | Error::Conflict(_)) => (StatusCode::BAD_REQUEST, "M_BAD_JSON"),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, "M_UNKNOWN"),
    };
    (
        status,
        Json(json!({"errcode":code,"error":"Matrix delivery not accepted."})),
    )
        .into_response()
}
