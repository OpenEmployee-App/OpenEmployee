use super::*;
use openemployee_store::issue_import::linear::mapping::{Create, Lookup, Page, Reassign};

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route(
            "/api/v1/connections/{id}/linear-assignees",
            post(lookup).put(create),
        )
        .route(
            "/api/v1/connections/{id}/linear-assignees/reassignment",
            post(review).put(reassign),
        )
        .layer(DefaultBodyLimit::max(4096))
        .layer(axum::middleware::map_response(
            |response: Response| async move {
                ([(header::CACHE_CONTROL, "private, no-store")], response).into_response()
            },
        ))
}

async fn lookup(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<Lookup>,
) -> Result<Json<Page>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(store.linear_assignee(&who, connection, input).await?))
}

async fn create(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<Create>,
) -> Result<StatusCode, ApiError> {
    let who = actor(&store, &headers).await?;
    store
        .create_linear_assignee(&who, connection, input)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn review(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<Lookup>,
) -> Result<Json<Page>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(
        store.linear_reassignment(&who, connection, input).await?,
    ))
}

async fn reassign(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<Reassign>,
) -> Result<StatusCode, ApiError> {
    let who = actor(&store, &headers).await?;
    store
        .reassign_linear_assignee(&who, connection, input)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
