use crate::api::{ApiError, actor};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::{get, post},
};
use openemployee_store::{
    Store,
    peer_delegation::{Acceptance, Offer},
};
use serde_json::Value;
use uuid::Uuid;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-platform"),
    any(
        not(feature = "ci-test-rest-knowledge"),
        feature = "ci-test-rest-workflows"
    )
))]
mod tests;

pub(crate) fn routes() -> Router<Store> {
    Router::new()
        .route("/api/v1/tasks/{id}/peer-delegations", post(offer))
        .route("/api/v1/tasks/{id}/handoff-options", get(options))
        .route("/api/v1/peer-delegations/inbox", get(inbox))
        .route("/api/v1/peer-delegations/{id}/review", get(review))
        .route("/api/v1/peer-delegations/{id}/resume", post(resume))
        .route("/api/v1/peer-delegations", get(list))
        .route("/api/v1/peer-delegations/{id}", get(details).delete(revoke))
        .route("/api/v1/peer-delegations/{id}/accept", post(accept))
        .layer(axum::middleware::map_response(
            |mut response: Response| async move {
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                );
                response
            },
        ))
}

#[derive(serde::Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Search {
    q: String,
    tab: Option<String>,
    before: Option<Uuid>,
}

async fn options(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Query(query): Query<Search>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .handoff_options(&actor(&store, &headers).await?, task, &query.q)
            .await?,
    ))
}
async fn inbox(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(query): Query<Search>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .handoff_inbox(
                &actor(&store, &headers).await?,
                &query.q,
                query.tab.as_deref().unwrap_or("all"),
                query.before,
            )
            .await?,
    ))
}
async fn review(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .handoff_review(&actor(&store, &headers).await?, id)
            .await?,
    ))
}
async fn resume(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    store
        .resume_handoff(&actor(&store, &headers).await?, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    before: Option<Uuid>,
}

async fn list(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .peer_delegations(&actor(&store, &headers).await?, page.before)
            .await?,
    ))
}

async fn offer(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Json(input): Json<Offer>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .offer_delegation(&actor(&store, &headers).await?, task, input)
            .await?,
    ))
}

async fn details(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .delegation(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

async fn accept(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Acceptance>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .accept_delegation(&actor(&store, &headers).await?, id, input)
            .await?,
    ))
}

async fn revoke(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    store
        .revoke_peer_delegation(&actor(&store, &headers).await?, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
