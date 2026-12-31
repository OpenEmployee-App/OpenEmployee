use crate::{
    api::{ApiError, CredentialKey, actor},
    execute::Runtime,
};
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::{get, post},
};
use openemployee_store::{
    Error, Store, TaskView,
    assistant::{Ask, Conversation, Handoff, Start},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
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
        .route("/api/v1/assistant", get(index).post(create))
        .route("/api/v1/assistant/{id}", get(thread).delete(forget))
        .route("/api/v1/assistant/{id}/messages", post(message))
        .route(
            "/api/v1/assistant/{id}/handoffs",
            get(handoffs).post(handoff),
        )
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    before: Option<Uuid>,
}

async fn index(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Query(query): Query<Cursor>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    let rows = store.assistant_threads(&who, query.before).await?;
    Ok(Json(json!({"items":rows,"configured":key.0.is_some()})))
}

async fn create(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Json(req): Json<Start>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    if key.0.is_none() {
        return Err(Error::Conflict("private conversations require the credential key").into());
    }
    Ok(Json(json!({"id":store.start_assistant(&who,req).await?})))
}

async fn thread(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Path(id): Path<Uuid>,
) -> Result<Json<Conversation>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(
        store
            .assistant_conversation(&who, id, key.0.as_deref().ok_or(Error::Denied)?)
            .await?,
    ))
}

async fn forget(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    store
        .forget_assistant(&actor(&store, &headers).await?, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn message(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Path(id): Path<Uuid>,
    Json(req): Json<Ask>,
) -> Result<Json<Conversation>, ApiError> {
    let who = actor(&store, &headers).await?;
    let key = key.0.as_deref().ok_or(Error::Denied)?;
    let runtime = Runtime::new(Duration::from_secs(25))
        .map_err(|_| Error::Conflict("model client unavailable"))?;
    let run = store.begin_assistant_turn(&who, id, req, key).await?;
    let result = async {
        let answer = runtime.private_reply(&store, &run, key).await?;
        store.finish_assistant_turn(&who, &run, &answer, key).await
    }
    .await;
    if let Err(error) = result {
        store.discard_assistant_turn(&run).await?;
        return Err(error.into());
    }
    Ok(Json(store.assistant_conversation(&who, id, key).await?))
}

async fn handoffs(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<TaskView>>, ApiError> {
    Ok(Json(
        store
            .assistant_handoffs(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

async fn handoff(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Path(id): Path<Uuid>,
    Json(req): Json<Handoff>,
) -> Result<Json<TaskView>, ApiError> {
    Ok(Json(
        store
            .assistant_handoff(&actor(&store, &headers).await?, id, req, key.0.as_deref())
            .await?,
    ))
}
