//! Team-scoped coordination. Reading status never assigns or wakes work.
use crate::api::{ApiError, actor};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::{get, post},
};
use openemployee_store::rounds::{Command, SchedulePlan};
use openemployee_store::{Store, rounds::Plan};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

pub(crate) fn routes() -> Router<Store> {
    Router::new()
        .route("/api/v1/rounds", get(list))
        .route("/api/v1/rounds/{id}", get(detail))
        .route("/api/v1/tasks/{id}/round-options", get(options))
        .route("/api/v1/tasks/{id}/rounds", post(create))
        .route("/api/v1/tasks/{id}/round-schedules", post(schedule))
        .route("/api/v1/round-schedules", get(schedules))
        .route("/api/v1/round-schedules/{id}", get(schedule_detail))
        .route("/api/v1/round-schedules/{id}/{command}", post(control))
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
struct Page {
    before: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Version {
    revision: i64,
}

async fn schedules(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .round_schedules(&actor(&store, &headers).await?, page.before)
            .await?,
    ))
}

async fn schedule_detail(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .round_schedule(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

async fn control(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((id, command)): Path<(Uuid, Command)>,
    Json(v): Json<Version>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .change_round_schedule(&actor(&store, &headers).await?, id, v.revision, command)
            .await?,
    ))
}

async fn schedule(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Json(plan): Json<SchedulePlan>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let operator = actor(&store, &headers).await?;
    let key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .ok_or(ApiError::BadInput("Provide an Idempotency-Key."))?;
    let (result, fresh) = store
        .create_round_schedule(&operator, task, plan, key)
        .await?;
    Ok((
        if fresh {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(result),
    ))
}

async fn list(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .team_rounds(&actor(&store, &headers).await?, page.before)
            .await?,
    ))
}

async fn detail(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .team_round(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    reuse: Option<Uuid>,
}

async fn options(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Query(query): Query<Options>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .round_options_for(&actor(&store, &headers).await?, task, query.reuse)
            .await?,
    ))
}

async fn create(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Json(plan): Json<Plan>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let operator = actor(&store, &headers).await?;
    let key = headers
        .get("idempotency-key")
        .and_then(|h| h.to_str().ok())
        .ok_or(ApiError::BadInput("Provide an Idempotency-Key."))?;
    let (round, created) = store.plan_round(&operator, task, plan, key).await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(round),
    ))
}
