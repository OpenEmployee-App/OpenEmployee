use super::*;
use openemployee_store::graph::{
    Claim, Entity, EntityInput, EntityReplacement, RelationDecision, RelationInput,
    ReplacementTarget, Resolve,
};

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route("/organization/resolve", post(resolve))
        .route("/organization/entities/{id}", get(neighbors))
        .route("/organization/reviews", get(reviews))
        .route(
            "/collections/{collection}/organization/relations/{id}/review",
            post(review),
        )
        .route(
            "/collections/{collection}/organization/replacement",
            post(replacement),
        )
        .route(
            "/collections/{collection}/organization/entities",
            put(entity),
        )
        .route(
            "/collections/{collection}/organization/relations",
            put(relation),
        )
        .route(
            "/collections/{collection}/organization/{kind}/{id}",
            delete(retire),
        )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewFilter {
    collection_id: Option<Uuid>,
    before: Option<Uuid>,
}

async fn reviews(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(filter): Query<ReviewFilter>,
) -> Result<Response, ApiError> {
    let caller = actor(&store, &headers).await?;
    let page = store
        .relation_reviews(&caller, filter.collection_id, filter.before)
        .await?;
    Ok(crate::api::checked_projection(&headers, json!(page)))
}

async fn review(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((collection, id)): Path<(Uuid, Uuid)>,
    Json(decision): Json<RelationDecision>,
) -> Result<Json<Value>, ApiError> {
    let caller = actor(&store, &headers).await?;
    let revision = store
        .review_relation(&caller, collection, id, decision)
        .await?;
    Ok(Json(json!({"id":id,"revision":revision})))
}

async fn resolve(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(request): Json<Resolve>,
) -> Result<Json<Vec<Entity>>, ApiError> {
    let caller = actor(&store, &headers).await?;
    Ok(Json(store.resolve_entities(&caller, request).await?))
}

async fn neighbors(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(cursor): Query<Cursor>,
) -> Result<Json<Value>, ApiError> {
    let caller = actor(&store, &headers).await?;
    Ok(Json(
        store
            .organization_neighbors(&caller, id, cursor.before)
            .await?,
    ))
}

async fn replacement(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(collection): Path<Uuid>,
    Json(request): Json<EntityReplacement>,
) -> Result<Json<ReplacementTarget>, ApiError> {
    let caller = actor(&store, &headers).await?;
    Ok(Json(
        store
            .entity_replacement(&caller, collection, request)
            .await?,
    ))
}

async fn entity(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(collection): Path<Uuid>,
    Json(request): Json<EntityInput>,
) -> Result<Json<Value>, ApiError> {
    let caller = actor(&store, &headers).await?;
    let id = request.id;
    let revision = store.save_entity(&caller, collection, request).await?;
    Ok(Json(json!({"id":id,"revision":revision})))
}

async fn relation(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(collection): Path<Uuid>,
    Json(request): Json<RelationInput>,
) -> Result<Json<Value>, ApiError> {
    let caller = actor(&store, &headers).await?;
    let id = request.id;
    let revision = store.save_relation(&caller, collection, request).await?;
    Ok(Json(json!({"id":id,"revision":revision})))
}

async fn retire(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((collection, kind, id)): Path<(Uuid, Claim, Uuid)>,
    Query(expected): Query<Revision>,
) -> Result<StatusCode, ApiError> {
    let caller = actor(&store, &headers).await?;
    store
        .retire_claim(&caller, collection, kind, id, expected.revision)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
