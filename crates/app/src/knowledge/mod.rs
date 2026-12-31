use crate::api::{ApiError, actor, actor_token};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use chrono::{DateTime, Utc};
use openemployee_store::{
    CollectionGrant, CollectionView, KnowledgeDocument, KnowledgeHit, KnowledgeQuery, Publication,
    PublisherKey, PublisherView, SearchLog, Store,
    search_timing::{self, Route, Stage},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
mod admission;
pub(crate) use admission::SearchGate;
mod answer;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod brief_tests;
mod calculation;
pub(crate) use calculation::qualification::Observer as CalculationObserver;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod calculation_handoff_tests;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod cloud_object_tests;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod confluence_tests;
mod corrections;
pub(crate) mod delegation;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod delegation_tests;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod drive_tests;
mod files;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod gmail_tests;
mod graph;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod graph_file_tests;
pub(crate) mod hybrid;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod jira_tests;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod linear_tests;
mod media;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod native_sync_tests;
mod notifications;
#[cfg(test)]
mod notion_tests;
mod oauth;
pub(crate) mod oauth_provider;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod outlook_tests;
mod ownership;
mod precedence;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod publisher_tests;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod record_tests;
#[cfg(test)]
mod repository_tests;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod s3_tests;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod shared_file_tests;
mod sources;
mod sync;

pub(crate) async fn mobile_citation(
    store: &Store,
    person: &openemployee_store::Human,
    id: Uuid,
    key: &crate::api::CredentialKey,
) -> Result<KnowledgeHit, ApiError> {
    let mut hit = store.citation_with_position(person, id, false).await?.hit;
    if hit.origin == "synchronized"
        && let Some(access) = store.citation_mailbox(person, &hit).await?
    {
        sync::confirm_mail_citation(store, person, &access, &hit, key).await?;
        hit = store.citation_with_position(person, id, false).await?.hit;
    }
    Ok(hit)
}
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod sync_contract_tests;
pub(crate) mod worker_sources;
pub(crate) use sync::poll;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod teams_tests;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod testrail_tests;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod tests;

pub fn routes() -> Router<Store> {
    let routes = Router::new()
        .merge(calculation::routes())
        .merge(corrections::routes())
        .merge(delegation::routes())
        .merge(files::routes())
        .merge(graph::routes())
        .merge(hybrid::routes())
        .merge(media::routes())
        .merge(notifications::routes())
        .merge(oauth::routes())
        .merge(ownership::routes())
        .merge(precedence::routes())
        .merge(sources::routes())
        .route(
            "/collections/{id}/sync",
            get(sync::status).put(sync::manage),
        )
        .route("/collections/{id}/lookup", post(sync::lookup))
        .route("/catalog", get(catalog))
        .route(
            "/seats/{id}/research",
            get(research).put(configure_research),
        )
        .route("/identity", get(identity).post(verify))
        .route("/collections", get(list).post(create))
        .route("/collections/{id}/members", get(members))
        .route(
            "/collections/{id}/directory",
            post(collection_directory).put(directory_grant),
        )
        .route(
            "/collections/{id}/members/{principal}",
            put(grant).delete(remove),
        )
        .route("/collections/{id}/documents", post(publish))
        .route("/collections/{id}/documents/{object}", delete(withdraw))
        .route("/collections/{id}/publishers", get(publishers).post(issue))
        .route("/collections/{id}/publishers/{key}", delete(revoke))
        .route("/search", post(search))
        .route("/ask", post(answer::ask))
        .route("/evidence/{id}", get(answer::evidence))
        .route("/history", get(history))
        .route("/history/{id}/feedback", put(feedback))
        .route("/citations/{id}", get(open))
        .layer(axum::middleware::map_response(
            |mut response: Response| async move {
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    header::HeaderValue::from_static("private, no-store"),
                );
                response
            },
        ));
    Router::new().nest("/api/v1/knowledge", routes)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmployeeCode {
    code: String,
}

async fn identity(State(store): State<Store>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    Ok(Json(
        json!({"verified":store.independently_verified(&human).await?,"id":human.id()}),
    ))
}

async fn verify(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(request): Json<EmployeeCode>,
) -> Result<Response, ApiError> {
    let human = actor(&store, &headers).await?;
    let token = store.verify_employee(&human, &request.code).await?;
    if headers.contains_key("x-openemployee-desk") {
        return crate::api::passkeys::browser_grant(&token);
    }
    Ok(Json(json!({"token":token})).into_response())
}

async fn research(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .research_settings(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

async fn configure_research(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<openemployee_store::ResearchSettings>,
) -> Result<StatusCode, ApiError> {
    store
        .configure_research(&actor(&store, &headers).await?, id, input)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn catalog(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<&'static [openemployee_connectors::Manifest]>, ApiError> {
    actor(&store, &headers).await?;
    Ok(Json(openemployee_connectors::manifests()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewCollection {
    id: Uuid,
    label: String,
}

async fn create(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(req): Json<NewCollection>,
) -> Result<Json<Value>, ApiError> {
    let id = store
        .create_collection(&actor(&store, &headers).await?, req.id, &req.label)
        .await?;
    Ok(Json(json!({"id":id})))
}

async fn list(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Vec<CollectionView>>, ApiError> {
    Ok(Json(
        store.collections(&actor(&store, &headers).await?).await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectoryRequest {
    query: Option<String>,
    after: Option<Uuid>,
}

async fn collection_directory(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<DirectoryRequest>,
) -> Result<Json<Value>, ApiError> {
    let owner = actor(&store, &headers).await?;
    Ok(Json(
        store
            .collection_directory(&owner, id, request.query.as_deref(), request.after)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectoryGrant {
    generation: i64,
    selection: String,
    grant: CollectionGrant,
}

async fn directory_grant(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<DirectoryGrant>,
) -> Result<Json<Value>, ApiError> {
    let owner = actor(&store, &headers).await?;
    let generation = store
        .grant_from_directory(
            &owner,
            id,
            request.generation,
            request.grant,
            &request.selection,
        )
        .await?;
    Ok(Json(json!({"generation":generation})))
}

async fn members(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<CollectionGrant>>, ApiError> {
    Ok(Json(
        store
            .collection_grants(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    revision: i64,
}

async fn grant(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((id, principal)): Path<(Uuid, Uuid)>,
    Query(expected): Query<Revision>,
    Json(grant): Json<CollectionGrant>,
) -> Result<Json<Value>, ApiError> {
    let generation = store
        .set_collection_grant(
            &actor(&store, &headers).await?,
            id,
            expected.revision,
            principal,
            Some(grant),
        )
        .await?;
    Ok(Json(json!({"generation":generation})))
}

async fn remove(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((id, principal)): Path<(Uuid, Uuid)>,
    Query(expected): Query<Revision>,
) -> Result<Json<Value>, ApiError> {
    let generation = store
        .set_collection_grant(
            &actor(&store, &headers).await?,
            id,
            expected.revision,
            principal,
            None,
        )
        .await?;
    Ok(Json(json!({"generation":generation})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Publish {
    expected_revision: i64,
    document: KnowledgeDocument,
}

async fn publish(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Publish>,
) -> Result<Json<Publication>, ApiError> {
    if let Some(key) = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .filter(|s| s.starts_with("oep_"))
    {
        return Ok(Json(
            store
                .ingest_knowledge(key, id, input.expected_revision, input.document)
                .await?,
        ));
    }
    Ok(Json(
        store
            .publish_knowledge(
                &actor(&store, &headers).await?,
                id,
                input.expected_revision,
                input.document,
            )
            .await?,
    ))
}

async fn withdraw(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((id, object)): Path<(Uuid, Uuid)>,
    Query(expected): Query<Revision>,
) -> Result<StatusCode, ApiError> {
    store
        .remove_knowledge(
            &actor(&store, &headers).await?,
            id,
            object,
            expected.revision,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Issue {
    label: String,
    expires_at: DateTime<Utc>,
}

async fn issue(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<Issue>,
) -> Result<Json<PublisherKey>, ApiError> {
    Ok(Json(
        store
            .create_publisher(
                &actor(&store, &headers).await?,
                id,
                &req.label,
                req.expires_at,
            )
            .await?,
    ))
}

async fn publishers(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<PublisherView>>, ApiError> {
    Ok(Json(
        store
            .knowledge_publishers(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

async fn revoke(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((id, key)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    store
        .revoke_publisher(&actor(&store, &headers).await?, id, key)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn search(
    State(store): State<Store>,
    headers: HeaderMap,
    gate: Option<axum::Extension<SearchGate>>,
    Json(req): Json<KnowledgeQuery>,
) -> Result<Response, ApiError> {
    search_timing::observe(
        Route::Search,
        async {
            let _slot = SearchGate::enter(gate, Route::Search).await?;
            let (id, hits) = store
                .search_for_session(actor_token(&headers)?, req, save_query(&headers))
                .await?
                .ok_or(ApiError::Unauthenticated)?;
            Ok(with_search_id(id, Json(hits)))
        },
        ApiError::storage_unavailable,
    )
    .await
}

fn with_search_id(id: Uuid, body: impl IntoResponse) -> Response {
    ([("x-openemployee-search-id", id.to_string())], body).into_response()
}

async fn feedback(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<openemployee_store::SearchFeedback>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    Ok(Json(store.rate_search(&human, id, input).await?))
}

fn save_query(headers: &HeaderMap) -> bool {
    headers
        .get("x-openemployee-save-query")
        .is_some_and(|value| value == "1")
}

async fn open(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    axum::Extension(key): axum::Extension<crate::api::CredentialKey>,
) -> Result<impl IntoResponse, ApiError> {
    let mut citation = checked_source(&store, &headers, id).await?;
    if citation.hit.origin == "synchronized" {
        let person = actor(&store, &headers).await?;
        if let Some(access) = store.citation_mailbox(&person, &citation.hit).await? {
            sync::confirm_mail_citation(&store, &person, &access, &citation.hit, &key).await?;
            citation = checked_source(&store, &headers, id).await?;
        }
    }
    Ok(([(header::VARY, POSITION_HEADER)], Json(citation)))
}

const POSITION_HEADER: &str = "X-OpenEmployee-Source-Position";

async fn checked_source(
    store: &Store,
    headers: &HeaderMap,
    id: Uuid,
) -> Result<openemployee_store::file::CheckedCitation, ApiError> {
    let positions = headers.get(POSITION_HEADER).is_some_and(|v| v == "include");
    Ok(store
        .citation_with_position(&actor(store, headers).await?, id, positions)
        .await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    before: Option<Uuid>,
}

async fn history(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(cursor): Query<Cursor>,
) -> Result<Json<Vec<SearchLog>>, ApiError> {
    Ok(Json(
        store
            .knowledge_history(&actor(&store, &headers).await?, cursor.before)
            .await?,
    ))
}
