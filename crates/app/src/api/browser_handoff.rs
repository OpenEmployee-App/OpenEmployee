use crate::api::{ApiError, actor};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, header},
    middleware::map_response,
    response::Response,
    routing::{post, put},
};
use openemployee_domain::browser_handoff::BrowserHandoff;
use openemployee_store::{
    Store,
    browser_handoff::{Challenge, Provider, Stop},
};
use serde::Deserialize;
use uuid::Uuid;

pub(crate) fn routes() -> Router<Store> {
    Router::new()
        .route(
            "/api/v1/seats/{id}/browser-sign-in",
            put(configure).delete(disable),
        )
        .route(
            "/api/v1/tasks/{id}/browser-handoffs",
            post(create).get(desk),
        )
        .route("/api/v1/browser-handoffs/{id}/take-over", post(take_over))
        .route("/api/v1/browser-handoffs/{id}/fill", post(fill))
        .route("/api/v1/browser-handoffs/{id}/check", post(check))
        .route("/api/v1/browser-handoffs/{id}/submit", post(submit))
        .route("/api/v1/browser-handoffs/{id}/resume", post(resume))
        .route("/api/v1/browser-handoffs/{id}/uncertain", post(uncertain))
        .route("/api/v1/browser-handoffs/{id}/blocked", post(blocked))
        .route("/api/v1/browser-handoffs/{id}/revoke", post(revoke))
        .route("/api/v1/browser-handoffs/{id}/reconcile", post(reconcile))
        .layer(map_response(async |mut response: Response| {
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("private, no-store"),
            );
            response
        }))
}

type Reply = Result<Json<serde_json::Value>, ApiError>;

async fn configure(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(seat): Path<Uuid>,
    Json(settings): Json<Provider>,
) -> Reply {
    store
        .configure_browser_sign_in(&actor(&store, &headers).await?, seat, Some(settings))
        .await?;
    Ok(Json(serde_json::json!({"enabled":true})))
}

async fn disable(State(store): State<Store>, headers: HeaderMap, Path(seat): Path<Uuid>) -> Reply {
    store
        .configure_browser_sign_in(&actor(&store, &headers).await?, seat, None)
        .await?;
    Ok(Json(serde_json::json!({"enabled":false})))
}

async fn desk(State(store): State<Store>, headers: HeaderMap, Path(task): Path<Uuid>) -> Reply {
    Ok(Json(
        store
            .browser_handoff_desk(&actor(&store, &headers).await?, task)
            .await?,
    ))
}

async fn check(State(store): State<Store>, headers: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    store
        .check_browser_control(&actor(&store, &headers).await?, id)
        .await?;
    Ok(Json(serde_json::json!({"active":true})))
}

async fn fill(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Challenge>, ApiError> {
    Ok(Json(
        store
            .authorize_browser_fill(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    proof: String,
}

async fn submit(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Proof>,
) -> Reply {
    store
        .begin_browser_submission(&actor(&store, &headers).await?, id, &input.proof)
        .await?;
    Ok(Json(serde_json::json!({"authorized":true})))
}

async fn create(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Json(mut handoff): Json<BrowserHandoff>,
) -> Result<Json<BrowserHandoff>, ApiError> {
    if handoff.task_id != task {
        return Err(ApiError::BadInput(
            "The handoff task does not match the route.",
        ));
    }
    handoff.task_id = task;
    Ok(Json(
        store
            .create_browser_handoff(&actor(&store, &headers).await?, handoff)
            .await?,
    ))
}

async fn take_over(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    store
        .take_over_browser_handoff(&actor(&store, &headers).await?, id)
        .await?;
    Ok(Json(
        serde_json::json!({"ok":true,"handoff":id,"state":"human_active"}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeBody {
    task_revision: i64,
    grant_digest: String,
    origin: String,
    #[serde(default)]
    proof: String,
}

async fn resume(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<ResumeBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    store
        .resume_browser_handoff(
            &actor(&store, &headers).await?,
            id,
            body.task_revision,
            &body.grant_digest,
            &body.origin,
            &body.proof,
        )
        .await?;
    Ok(Json(
        serde_json::json!({"ok":true,"handoff":id,"state":"returned"}),
    ))
}

async fn uncertain(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    store
        .stop_browser_handoff(&actor(&store, &headers).await?, id, Stop::Uncertain)
        .await?;
    Ok(Json(
        serde_json::json!({"ok":true,"handoff":id,"state":"reconciliation"}),
    ))
}

async fn revoke(State(store): State<Store>, headers: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    let state = store
        .stop_browser_handoff(&actor(&store, &headers).await?, id, Stop::Revoke)
        .await?;
    Ok(Json(serde_json::json!({"state":state})))
}

async fn blocked(State(store): State<Store>, headers: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    let state = store
        .stop_browser_handoff(&actor(&store, &headers).await?, id, Stop::Blocked)
        .await?;
    Ok(Json(serde_json::json!({"state":state})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reconcile {
    task_revision: i64,
    artifact_id: Uuid,
}

async fn reconcile(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Reconcile>,
) -> Reply {
    store
        .reconcile_browser_handoff(
            &actor(&store, &headers).await?,
            id,
            input.task_revision,
            input.artifact_id,
        )
        .await?;
    Ok(Json(
        serde_json::json!({"state":"revoked","task_state":"waiting"}),
    ))
}
