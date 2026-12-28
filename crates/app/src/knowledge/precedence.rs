use super::*;
use openemployee_store::precedence::{Attestation, Decision};
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod tests;

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route("/collections/{id}/precedence", get(history).post(attest))
        .route("/collections/{id}/precedence/{decision}", delete(retire))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    before: Option<Uuid>,
}

async fn history(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(collection): Path<Uuid>,
    Query(page): Query<Page>,
) -> Result<Json<Vec<Decision>>, ApiError> {
    let human = actor(&store, &headers).await?;
    Ok(Json(
        store
            .precedence_history(&human, collection, page.before)
            .await?,
    ))
}

async fn attest(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(collection): Path<Uuid>,
    Json(input): Json<Attestation>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    let id = input.id;
    let generation = store.attest_precedence(&human, collection, input).await?;
    Ok(Json(json!({"id":id,"generation":generation})))
}

async fn retire(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((collection, id)): Path<(Uuid, Uuid)>,
    Query(expected): Query<Revision>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    let generation = store
        .withdraw_precedence(&human, collection, id, expected.revision)
        .await?;
    Ok(Json(json!({"id":id,"generation":generation})))
}
