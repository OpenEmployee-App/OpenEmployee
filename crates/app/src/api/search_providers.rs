use super::*;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use openemployee_store::SearchPlan;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Catalog {
    connection_id: Option<Uuid>,
    after: Option<Uuid>,
}

pub(super) async fn list(
    State(store): State<Store>,
    headers: HeaderMap,
    axum::Extension(key): axum::Extension<CredentialKey>,
    page: Result<Query<Catalog>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let human = actor(&store, &headers).await?;
    let Query(page) =
        page.map_err(|_| ApiError::BadInput("Check the search provider selection."))?;
    let mut data = store
        .search_connections(&human, page.connection_id, page.after)
        .await?;
    data["credential_key"] = json!(key.0.is_some());
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(data)))
}

pub(super) async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    body: Result<Json<SearchPlan>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let human = actor(&store, &headers).await?;
    let Json(plan) = body.map_err(|_| ApiError::BadInput("Check the public search settings."))?;
    let data = store.preview_search(&human, &plan).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(data)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Save {
    plan: SearchPlan,
    digest: String,
    credential: Option<String>,
}

pub(super) async fn save(
    State(store): State<Store>,
    headers: HeaderMap,
    axum::Extension(key): axum::Extension<CredentialKey>,
    body: Result<Json<Save>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let human = actor(&store, &headers).await?;
    let Json(request) =
        body.map_err(|_| ApiError::BadInput("Check the reviewed search settings."))?;
    let data = store
        .save_search(
            &human,
            &request.plan,
            &request.digest,
            request.credential,
            key.0.as_deref(),
        )
        .await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(data)))
}
