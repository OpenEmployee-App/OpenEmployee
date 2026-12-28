use super::*;
use openemployee_store::collection_ownership::Request;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod tests;

pub(super) fn routes() -> Router<Store> {
    Router::new().route("/collections/{id}/ownership", get(status).post(change))
}

async fn status(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(collection): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    Ok(Json(store.collection_ownership(&human, collection).await?))
}

async fn change(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(collection): Path<Uuid>,
    Json(input): Json<Request>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    Ok(Json(
        store
            .change_collection_ownership(&human, collection, input)
            .await?,
    ))
}
