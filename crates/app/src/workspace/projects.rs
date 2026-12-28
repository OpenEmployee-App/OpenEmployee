use crate::api::{ApiError, actor};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::{delete, get, post},
};
use openemployee_store::{AssignProject, ProjectView, Store};
use openemployee_store::{BindDelivery, DeliveryBinding, development_operations};
use uuid::Uuid;

pub(crate) fn routes() -> Router<Store> {
    Router::new()
        .route("/api/v1/development/operations", get(operations))
        .route("/api/v1/tasks/{task}/engineering", get(engineering))
        .route(
            "/api/v1/tasks/{task}/engineering/code-grant",
            post(project_host),
        )
        .route("/api/v1/tasks/{task}/delivery", get(delivery).post(bind))
        .route(
            "/api/v1/tasks/{task}/development",
            get(project).post(assign),
        )
        .route("/api/v1/tasks/{task}/development/{project}", delete(revoke))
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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct HostGrant {
    seat_id: Uuid,
    revision: i64,
    policy_revision: i64,
    grant: openemployee_store::WorkspaceCodeGrant,
}

async fn project_host(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Json(input): Json<HostGrant>,
) -> Result<StatusCode, ApiError> {
    store
        .grant_project_host(
            &actor(&store, &headers).await?,
            task,
            input.seat_id,
            input.revision,
            input.policy_revision,
            input.grant,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn engineering(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(
        store
            .engineering_desk(&actor(&store, &headers).await?, task)
            .await?,
    ))
}

async fn operations(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Vec<openemployee_domain::integrations::Operation>>, ApiError> {
    actor(&store, &headers).await?;
    Ok(Json(development_operations()))
}

async fn bind(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Json(input): Json<BindDelivery>,
) -> Result<Json<DeliveryBinding>, ApiError> {
    Ok(Json(
        store
            .bind_delivery(&actor(&store, &headers).await?, task, input)
            .await?,
    ))
}

async fn delivery(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
) -> Result<Json<DeliveryBinding>, ApiError> {
    Ok(Json(
        store
            .delivery(&actor(&store, &headers).await?, task)
            .await?,
    ))
}

async fn project(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
) -> Result<Json<ProjectView>, ApiError> {
    Ok(Json(
        store.project(&actor(&store, &headers).await?, task).await?,
    ))
}

async fn assign(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Json(input): Json<AssignProject>,
) -> Result<(StatusCode, Json<ProjectView>), ApiError> {
    let view = store
        .assign_project(&actor(&store, &headers).await?, task, input)
        .await?;
    Ok((StatusCode::CREATED, Json(view)))
}

async fn revoke(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((task, id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    store
        .revoke_project(&actor(&store, &headers).await?, task, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
