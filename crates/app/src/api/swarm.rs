use crate::api::{ApiError, actor};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::{get, post},
};
use openemployee_domain::Effect;
use openemployee_domain::swarm::{
    SwarmEvaluation, SwarmEvidence, SwarmMessage, SwarmMessageKind, SwarmPlan, SwarmRun,
    SwarmStatus,
};
use openemployee_store::{Store, SwarmSettlement};
use serde::Deserialize;
use uuid::Uuid;

pub(crate) fn routes() -> Router<Store> {
    Router::new()
        .route("/api/v1/swarm-plans/validate", post(validate))
        .route("/api/v1/swarm-plans", get(list).post(create))
        .route("/api/v1/swarm-plans/{id}", get(read))
        .route("/api/v1/swarm-plans/{id}/preview", get(preview))
        .route("/api/v1/swarm-plans/{id}/runs", post(start))
        .route("/api/v1/swarm-runs", get(runs))
        .route("/api/v1/swarm-runs/{id}/control", get(control))
        .route("/api/v1/swarm-runs/{id}/schedule", post(schedule))
        .route("/api/v1/swarm-children/{id}/replace", post(replace))
        .route("/api/v1/swarm-runs/{id}/status", post(status))
        .route(
            "/api/v1/swarm-runs/{id}/budget/reserve",
            post(reserve_budget),
        )
        .route("/api/v1/swarm-runs/{id}/budget/settle", post(settle_budget))
        .route(
            "/api/v1/swarm-runs/{id}/emergency-stop",
            post(emergency_stop),
        )
        .route("/api/v1/swarm-runs/{id}/children", post(child))
        .route("/api/v1/swarm-runs/{id}/messages", post(message))
        .route("/api/v1/swarm-runs/{id}/evidence", post(evidence))
        .route("/api/v1/swarm-runs/{id}/evaluations", post(evaluation))
        .route("/api/v1/swarm-runs/{id}", get(snapshot))
        .route(
            "/api/v1/swarm-runs/{id}/evidence-manifest",
            get(evidence_manifest),
        )
        .route("/api/v1/swarm-children/{id}/start", post(start_child))
        .route("/api/v1/swarm-children/{id}/finish", post(finish_child))
        .route("/api/v1/swarm-children/{id}/fence", post(fence_child))
        .route("/api/v1/swarm-children/{id}/effect", post(effect))
}

async fn runs(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    Ok(Json(
        store.mobile_runs(&actor(&store, &headers).await?).await?,
    ))
}

async fn control(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(
        store
            .swarm_control(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

async fn schedule(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    store
        .schedule_swarm(&actor(&store, &headers).await?, id)
        .await?;
    Ok(Json(serde_json::json!({"scheduled":true,"run":id})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replacement {
    standby_seat: Option<Uuid>,
}

async fn replace(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<Replacement>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let next = store
        .replace_swarm_child(&actor(&store, &headers).await?, id, body.standby_seat)
        .await?;
    Ok(Json(serde_json::json!({"replaced":id,"child":next})))
}

async fn validate(Json(plan): Json<SwarmPlan>) -> Result<Json<serde_json::Value>, ApiError> {
    plan.validate()
        .map_err(|_| ApiError::BadInput("invalid swarm plan"))?;
    Ok(Json(serde_json::json!({
        "valid": true,
        "plan_digest": plan.digest(),
        "revision": plan.revision
    })))
}

async fn create(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(plan): Json<SwarmPlan>,
) -> Result<Json<SwarmPlan>, ApiError> {
    Ok(Json(
        store
            .create_swarm_plan(&actor(&store, &headers).await?, plan)
            .await?,
    ))
}

async fn list(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Vec<SwarmPlan>>, ApiError> {
    Ok(Json(
        store.swarm_plans(&actor(&store, &headers).await?).await?,
    ))
}

async fn read(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<SwarmPlan>, ApiError> {
    Ok(Json(
        store
            .swarm_plan(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (plan, ready_nodes) = store
        .swarm_plan_preview(&actor(&store, &headers).await?, id)
        .await?;
    Ok(Json(serde_json::json!({
        "plan": plan,
        "plan_digest": plan.digest(),
        "ready_nodes": ready_nodes,
    })))
}

async fn start(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<SwarmRun>, ApiError> {
    let expected = headers
        .get("x-openemployee-plan-digest")
        .map(|h| {
            h.to_str()
                .map_err(|_| ApiError::BadInput("invalid plan digest"))
        })
        .transpose()?;
    Ok(Json(
        store
            .start_swarm_revision(&actor(&store, &headers).await?, id, expected)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StatusBody {
    status: SwarmStatus,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettlementBody {
    reservation_id: Uuid,
    usage: SwarmSettlement,
}

async fn reserve_budget(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<SettlementBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    store
        .reserve_swarm_budget(
            &actor(&store, &headers).await?,
            id,
            body.reservation_id,
            body.usage,
        )
        .await?;
    Ok(Json(
        serde_json::json!({"ok":true,"run":id,"reservation":body.reservation_id}),
    ))
}

async fn settle_budget(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<SettlementBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    store
        .settle_swarm_budget(
            &actor(&store, &headers).await?,
            id,
            body.reservation_id,
            body.usage,
        )
        .await?;
    Ok(Json(
        serde_json::json!({"ok":true,"run":id,"reservation":body.reservation_id,"settled":true}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChildBody {
    node_id: String,
    seat_id: Option<Uuid>,
    #[serde(default)]
    grant_digest: String,
}

async fn child(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(run): Path<Uuid>,
    Json(body): Json<ChildBody>,
) -> Result<Json<openemployee_domain::swarm::SwarmChild>, ApiError> {
    Ok(Json(
        store
            .spawn_swarm_child(
                &actor(&store, &headers).await?,
                run,
                &body.node_id,
                body.seat_id,
                &body.grant_digest,
            )
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageBody {
    execution_id: Option<Uuid>,
    source_node: String,
    destination_node: Option<String>,
    kind: SwarmMessageKind,
    audience: String,
    payload: serde_json::Value,
    payload_digest: String,
    created_at: String,
}

async fn message(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(run): Path<Uuid>,
    Json(body): Json<MessageBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    store
        .append_swarm_message_for(
            &actor(&store, &headers).await?,
            SwarmMessage {
                id: Uuid::new_v4(),
                run_id: run,
                source_node: body.source_node,
                destination_node: body.destination_node,
                kind: body.kind,
                audience: body.audience,
                payload: body.payload,
                payload_digest: body.payload_digest,
                created_at: body.created_at,
            },
            body.execution_id,
        )
        .await?;
    Ok(Json(serde_json::json!({"ok":true,"run":run})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EvidenceBody {
    execution_id: Option<Uuid>,
    node_id: String,
    kind: String,
    digest: String,
    source_revision: Option<String>,
    artifact_id: Option<Uuid>,
    verified: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EvaluationBody {
    execution_id: Option<Uuid>,
    node_id: Option<String>,
    evaluator: String,
    status: String,
    independent: bool,
    details_digest: String,
}

async fn evaluation(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(run): Path<Uuid>,
    Json(body): Json<EvaluationBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    store
        .record_swarm_evaluation_for(
            &actor(&store, &headers).await?,
            SwarmEvaluation {
                id: Uuid::new_v4(),
                run_id: run,
                node_id: body.node_id,
                evaluator: body.evaluator,
                status: body.status,
                independent: body.independent,
                details_digest: body.details_digest,
            },
            body.execution_id,
        )
        .await?;
    Ok(Json(serde_json::json!({"ok":true,"run":run})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LeaseBody {
    lease_token: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EffectBody {
    lease_token: Uuid,
    destination: String,
    effect: Effect,
}

async fn effect(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<EffectBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let proposal = store
        .propose_swarm_effect(
            &actor(&store, &headers).await?,
            id,
            body.lease_token,
            &body.destination,
            body.effect,
        )
        .await?;
    Ok(Json(serde_json::json!({
        "ok": true,
        "child": id,
        "proposal": proposal
    })))
}

async fn start_child(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<LeaseBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    store
        .start_swarm_child(&actor(&store, &headers).await?, id, body.lease_token)
        .await?;
    Ok(Json(
        serde_json::json!({"ok":true,"child":id,"state":"running"}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FinishBody {
    lease_token: Uuid,
    state: String,
}

async fn finish_child(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<FinishBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    store
        .finish_swarm_child(
            &actor(&store, &headers).await?,
            id,
            body.lease_token,
            &body.state,
        )
        .await?;
    Ok(Json(
        serde_json::json!({"ok":true,"child":id,"state":body.state}),
    ))
}

async fn fence_child(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<LeaseBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    store
        .fence_swarm_child(&actor(&store, &headers).await?, id, body.lease_token)
        .await?;
    Ok(Json(
        serde_json::json!({"ok":true,"child":id,"state":"fenced"}),
    ))
}

async fn evidence(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(run): Path<Uuid>,
    Json(body): Json<EvidenceBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    store
        .record_swarm_evidence_for(
            &actor(&store, &headers).await?,
            SwarmEvidence {
                id: Uuid::new_v4(),
                run_id: run,
                node_id: body.node_id,
                kind: body.kind,
                digest: body.digest,
                source_revision: body.source_revision,
                artifact_id: body.artifact_id,
                verified: body.verified,
            },
            body.execution_id,
        )
        .await?;
    Ok(Json(serde_json::json!({"ok":true,"run":run})))
}

async fn snapshot(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(run): Path<Uuid>,
) -> Result<Json<openemployee_domain::swarm::SwarmSnapshot>, ApiError> {
    Ok(Json(
        store
            .swarm_snapshot(&actor(&store, &headers).await?, run)
            .await?,
    ))
}

async fn evidence_manifest(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(run): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let snapshot = store
        .swarm_snapshot(&actor(&store, &headers).await?, run)
        .await?;
    Ok(Json(crate::swarm_cli::manifest(snapshot)))
}

async fn status(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<StatusBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    store
        .set_swarm_status(&actor(&store, &headers).await?, id, body.status)
        .await?;
    Ok(Json(
        serde_json::json!({"ok":true,"run":id,"status":body.status}),
    ))
}

async fn emergency_stop(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    store
        .emergency_stop_swarm(&actor(&store, &headers).await?, id)
        .await?;
    Ok(Json(
        serde_json::json!({"ok":true,"run":id,"status":"canceled"}),
    ))
}
