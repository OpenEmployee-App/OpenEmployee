use super::*;
use openemployee_store::calculation::{Proof, Review, Specification};
mod lookup;
pub(super) mod qualification;
mod suggest;
mod table;

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route("/citations/{id}/numbers", get(rows))
        .route("/calculations", get(recent).post(preview))
        .route("/calculations/table", post(lookup::preview))
        .route("/calculations/suggest", post(suggest::suggest))
        .route("/calculations/{id}", get(proof))
        .route("/calculations/{id}/approve", post(approve))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    after: Option<i32>,
    #[serde(default)]
    exact: bool,
}

async fn rows(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    if page.after.is_some_and(|n| n < 0 || page.exact) {
        return Err(ApiError::BadInput("Invalid row offset."));
    }
    Ok(Json(
        store
            .calculation_rows(&actor(&store, &headers).await?, id, page.after, page.exact)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    request_id: Uuid,
    specification: Specification,
}

async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(input): Json<Proposal>,
) -> Result<Json<Review>, ApiError> {
    Ok(Json(
        store
            .preview_calculation(
                &actor(&store, &headers).await?,
                input.request_id,
                input.specification,
            )
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    digest: String,
}

async fn approve(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Confirmation>,
) -> Result<Json<Proof>, ApiError> {
    Ok(Json(
        store
            .approve_calculation(&actor(&store, &headers).await?, id, &input.digest)
            .await?,
    ))
}

async fn proof(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Proof>, ApiError> {
    Ok(Json(
        store
            .calculation_proof(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

async fn recent(State(store): State<Store>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .recent_calculations(&actor(&store, &headers).await?)
            .await?,
    ))
}
