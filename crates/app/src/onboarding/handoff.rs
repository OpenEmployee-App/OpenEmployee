use super::*;
use openemployee_store::onboarding::handoff::{Acceptance, OfferRequest};

pub(super) async fn options(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let teacher = actor(&store, &headers).await?;
    Ok(Json(store.teaching_options(&teacher, id).await?))
}

pub(super) async fn offer(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<OfferRequest>,
) -> Result<Json<Value>, ApiError> {
    let teacher = actor(&store, &headers).await?;
    Ok(Json(store.offer_teaching(&teacher, id, request).await?))
}

pub(super) async fn inbox(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let owner = actor(&store, &headers).await?;
    Ok(Json(store.received_teaching(&owner).await?))
}

pub(super) async fn preview(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let owner = actor(&store, &headers).await?;
    Ok(Json(store.preview_teaching(&owner, id).await?))
}

pub(super) async fn accept(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<Acceptance>,
) -> Result<Json<Value>, ApiError> {
    let owner = actor(&store, &headers).await?;
    let revision = store.accept_teaching(&owner, id, request).await?;
    Ok(Json(json!({"revision":revision})))
}

pub(super) async fn end(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<axum::http::StatusCode, ApiError> {
    let human = actor(&store, &headers).await?;
    store.end_teaching_offer(&human, id).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}
