use super::*;
use openemployee_store::routing::{Reference, RelationshipView, Transfer};

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route(
            "/api/v1/assignment-queues/{id}/relationship",
            post(lookup).put(transfer),
        )
        .layer(DefaultBodyLimit::max(2048))
        .layer(axum::middleware::map_response(
            |mut response: Response| async move {
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    axum::http::HeaderValue::from_static("private, no-store"),
                );
                response
            },
        ))
}

async fn lookup(
    State(store): State<Store>,
    Path(queue): Path<Uuid>,
    headers: HeaderMap,
    Json(reference): Json<Reference>,
) -> Result<Json<RelationshipView>, ApiError> {
    let actor = actor(&store, &headers).await?;
    Ok(Json(
        store.queue_relationship(&actor, queue, reference).await?,
    ))
}

async fn transfer(
    State(store): State<Store>,
    Path(queue): Path<Uuid>,
    headers: HeaderMap,
    Json(change): Json<Transfer>,
) -> Result<Json<RelationshipView>, ApiError> {
    let actor = actor(&store, &headers).await?;
    Ok(Json(
        store.transfer_relationship(&actor, queue, change).await?,
    ))
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;
