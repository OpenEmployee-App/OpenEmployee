use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{delete, get, post},
};
use chrono::{DateTime, Utc};
use openemployee_domain::RolePack;
use openemployee_store::{Error, Human, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

mod browser_handoff;
mod diagnostics;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod diagnostics_tests;
mod linear_assignees;
mod mcp_inbound;
mod mcp_servers;
mod mobile;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod model_recovery_tests;
pub(crate) mod passkeys;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod procedure_discovery_tests;
mod queue_relationship;
mod search_providers;
mod seat_setup;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod seat_setup_tests;
mod sessions;
mod swarm;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod task_usage_tests;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tool_catalog_tests;

pub fn router(
    store: Store,
    key: Option<std::sync::Arc<openemployee_store::Keyring>>,
    artifacts: crate::artifacts::Artifacts,
) -> Router {
    Router::new()
        .merge(crate::assistant::routes())
        .merge(crate::gateway::routes())
        .merge(browser_handoff::routes())
        .merge(crate::hooks::routes())
        .merge(crate::local_admin::routes())
        .merge(crate::meetings::routes())
        .merge(crate::chat_setup::routes())
        .merge(sessions::routes())
        .merge(mobile::routes())
        .merge(mcp_inbound::routes())
        .route("/api/v1/local/passkeys/available", get(passkeys::available))
        .merge(crate::knowledge::routes())
        .merge(crate::onboarding::routes())
        .merge(crate::qualification::routes())
        .merge(crate::rounds::routes())
        .merge(crate::peer_delegation::routes())
        .merge(swarm::routes())
        .merge(crate::pull_watch::routes())
        .merge(crate::workspace::packages::routes())
        .merge(crate::workspace::projects::routes())
        .merge(crate::ui::routes())
        .route("/readyz", get(ready))
        .route("/shared/{token}", get(crate::artifact_links::page))
        .route("/assets/shared.js", get(crate::artifact_links::script))
        .route(
            "/api/v1/artifact-delivery",
            post(crate::artifact_links::configure).delete(crate::artifact_links::disable),
        )
        .route(
            "/api/v1/artifacts/{id}/external-link",
            post(crate::artifact_links::make),
        )
        .route(
            "/api/v1/artifacts/{id}/external-links",
            get(crate::artifact_links::recipients),
        )
        .route(
            "/api/v1/artifact-links/{id}/revoke",
            post(crate::artifact_links::revoke),
        )
        .route(
            "/api/v1/shared/{token}/challenge",
            post(crate::artifact_links::challenge),
        )
        .route(
            "/api/v1/shared/{token}/download",
            post(crate::artifact_links::download).head(crate::artifact_links::confirm),
        )
        .route("/api/v1/modules/approve", post(crate::modules::approve))
        .route("/api/v1/modules/revoke", post(crate::modules::revoke))
        .route(
            "/api/v1/tasks/{id}/transform",
            post(crate::modules::transform),
        )
        .route(
            "/api/v1/tasks/{id}/transform-requirements",
            get(crate::modules::requirements).post(crate::modules::require),
        )
        .route(
            "/api/v1/artifacts/{id}",
            get(crate::artifacts::download).head(crate::artifacts::access),
        )
        .route("/api/v1/tasks/{id}/files", get(crate::artifacts::list))
        .route(
            "/api/v1/tasks/{id}/result-files/{revision}",
            get(crate::artifacts::result_file),
        )
        .route(
            "/api/v1/tasks/{id}/document-review",
            get(crate::artifacts::review).post(crate::artifacts::request_review),
        )
        .route(
            "/api/v1/tasks/{id}/document-review/{review}",
            delete(crate::artifacts::revoke_review),
        )
        .route(
            "/api/v1/artifacts/{id}/preview",
            get(crate::artifacts::preview),
        )
        .route(
            "/api/v1/artifacts/{id}/publish",
            post(crate::artifacts::publish),
        )
        .route("/api/v1/seats", get(seats).post(deploy))
        .route("/api/v1/seat-setup/options", get(seat_setup_options))
        .route("/api/v1/seats/{id}/tools", get(seat_tools))
        .route(
            "/api/v1/seats/{id}/mcp-tools",
            get(mcp_tools).put(set_mcp_tools),
        )
        .route(
            "/api/v1/seats/{id}/vision-options",
            get(crate::vision::options),
        )
        .route(
            "/api/v1/seats/{id}/vision-specialist",
            get(crate::vision::binding)
                .post(crate::vision::set)
                .delete(crate::vision::remove),
        )
        .route("/api/v1/seats/{id}/facts", get(seat_facts))
        .route("/api/v1/seats/{id}/skills", get(seat_skills))
        .route("/api/v1/seats/{id}/skill-review", post(skill_review))
        .route("/api/v1/seats/{id}/skills/pin/{name}", post(pin_skill))
        .route(
            "/api/v1/seats/{id}/skills/{skill}/replay",
            post(replay_skill),
        )
        .route(
            "/api/v1/seats/{id}/diagnostics",
            get(diagnostics::status)
                .post(diagnostics::start)
                .delete(diagnostics::stop),
        )
        .route("/api/v1/tasks/{id}/diagnostics", get(diagnostics::export))
        .route("/api/v1/tasks/{id}/mail-evidence", get(mail_evidence))
        .route(
            "/api/v1/tasks/{id}/support-review",
            get(support_review).post(confirm_support),
        )
        .route(
            "/api/v1/seats/{id}/source-rules",
            get(source_rules).post(set_source_rules),
        )
        .route("/api/v1/tasks/{id}/facts", post(record_fact))
        .route("/api/v1/tasks/{id}/skills", post(suggest_skill))
        .route("/api/v1/tasks/{id}/skills/draft", post(draft_skill))
        .route(
            "/api/v1/tasks/{id}/learning",
            get(learning).post(review_learning),
        )
        .route("/api/v1/tasks/{id}/learning/find", post(find_methods))
        .route(
            "/api/v1/tasks/{id}/learning/record",
            get(task_method_record),
        )
        .route("/api/v1/teams", get(list_teams).post(add_team))
        .route("/api/v1/teams/{id}/members", post(membership))
        .route("/api/v1/employees", post(employee))
        .route("/api/v1/employees/{id}/session", post(issue_session))
        .route("/api/v1/connections", post(register_connection))
        .route(
            "/api/v1/connections/{id}/cards",
            post(enable_cards).delete(disable_cards),
        )
        .route("/api/v1/tasks/{id}/cards", get(task_cards).post(issue_card))
        .route("/api/v1/tasks/{id}/cards/issued/{key}", get(issued_card))
        .route("/api/v1/tasks/{id}/card-recipients", get(card_recipients))
        .route("/api/v1/tasks/{id}/cards/{card}", delete(withdraw_card))
        .route("/api/v1/connections/preset", post(register_preset))
        .route(
            "/api/v1/connections/search",
            get(search_providers::list).post(search_providers::save),
        )
        .route(
            "/api/v1/connections/search/preview",
            post(search_providers::preview),
        )
        .route("/api/v1/connections/openapi", post(register_openapi))
        .route("/api/v1/connections/mcp", get(mcp_servers::list))
        .route(
            "/api/v1/connections/linear-assignments",
            get(linear_readers),
        )
        .route("/api/v1/mail-intake", get(inbox_connections))
        .route(
            "/api/v1/connections/{id}/mail-intake/choices",
            get(inbox_choices),
        )
        .route(
            "/api/v1/connections/{id}/mail-intake",
            get(inbox_status).post(bind_inbox),
        )
        .route(
            "/api/v1/connections/{id}/mail-intake/{binding}",
            delete(remove_inbox),
        )
        .route(
            "/api/v1/connections/{id}/mail-intake/{binding}/pause",
            post(pause_inbox),
        )
        .route(
            "/api/v1/connections/{id}/mail-intake/{binding}/resume",
            post(resume_inbox),
        )
        .route(
            "/api/v1/connections/{id}/tracker-notifications",
            post(crate::tracker_notifications::enable)
                .delete(crate::tracker_notifications::disable),
        )
        .route(
            "/api/v1/ingress/tracker/{id}",
            post(crate::tracker_notifications::event),
        )
        .route(
            "/api/v1/connections/{id}/tracker-assignees",
            post(bind_tracker),
        )
        .route(
            "/api/v1/connections/{id}/linear-assignment",
            get(crate::execute::issue_import::linear::status)
                .post(crate::execute::issue_import::linear::bind),
        )
        .route(
            "/api/v1/issue-imports",
            post(crate::execute::issue_import::submit),
        )
        .route(
            "/api/v1/seats/{id}/issue-imports",
            get(crate::execute::issue_import::choices),
        )
        .route(
            "/api/v1/connections/{id}/slack",
            post(crate::slack::configure),
        )
        .route(
            "/api/v1/connections/{id}/slack/actors",
            post(crate::slack::link),
        )
        .route(
            "/api/v1/connections/{id}/slack/routes",
            post(crate::slack::route),
        )
        .route("/api/v1/ingress/slack/{id}", post(crate::slack::event))
        .route(
            "/api/v1/ingress/slack/{id}/cards",
            post(crate::slack::cards),
        )
        .route(
            "/api/v1/connections/{id}/teams",
            post(crate::teams::configure),
        )
        .route(
            "/api/v1/connections/{id}/teams/actors",
            post(crate::teams::link),
        )
        .route(
            "/api/v1/connections/{id}/teams/routes",
            post(crate::teams::route),
        )
        .route(
            "/api/v1/connections/{id}/teams/result-routes",
            post(crate::teams_delivery::bind),
        )
        .route(
            "/api/v1/connections/{id}/teams/result-routes/{object}",
            delete(crate::teams_delivery::unbind),
        )
        .route("/api/v1/ingress/teams/{id}", post(crate::teams::event))
        .route("/api/v1/bindings", post(register_binding))
        .route("/api/v1/models", get(list_models).post(register_model))
        .route(
            "/api/v1/models/{id}/rates",
            get(model_rates).put(update_rates),
        )
        .route("/api/v1/usage/scopes", get(usage_scopes))
        .route("/api/v1/usage", get(usage))
        .route("/api/v1/tasks/{id}/usage", get(task_usage))
        .route("/api/v1/models/{id}/replay", post(replay_model))
        .route(
            "/api/v1/models/{id}/probe",
            get(crate::probes::latest).post(crate::probes::run),
        )
        .route("/api/v1/session", get(session_info))
        .route(
            "/api/v1/budget",
            get(company_spend)
                .post(company_budget)
                .put(reviewed_company_budget),
        )
        .route(
            "/api/v1/seats/{id}/budget",
            post(seat_budget).put(reviewed_seat_budget),
        )
        .route(
            "/api/v1/seats/{id}/discovery",
            get(discovery).put(configure_discovery),
        )
        .route("/api/v1/seats/{id}/interruptions", post(interruptions))
        .route("/api/v1/tasks/{id}/priority", post(task_priority))
        .route("/api/v1/tasks/{id}/handoff", post(handoff))
        .route("/api/v1/tasks/{id}/correct", post(correct))
        .route("/api/v1/tasks/{id}/retry", post(retry_task))
        .route("/api/v1/tasks/{id}/retry-report", post(retry_report))
        .route("/api/v1/tasks/{id}/standby", get(standbys).put(set_standby))
        .route(
            "/api/v1/tasks/{id}/standby/{rule}",
            delete(withdraw_standby),
        )
        .route("/api/v1/tasks/{id}/model-recovery", get(model_recovery))
        .route("/api/v1/tasks/{id}/restart-model", post(restart_model))
        .route("/api/v1/feedback/{id}/revoke", post(revoke_feedback))
        .route("/api/v1/commitments/{id}/fulfill", post(fulfill))
        .route(
            "/api/v1/workspaces/{seat}",
            get(workspace).post(wake_workspace),
        )
        .route("/api/v1/workspaces/{seat}/status", get(workspace_status))
        .route("/api/v1/workspaces/{seat}/handoff", get(workspace_handoff))
        .route(
            "/api/v1/workspaces/{seat}/code-grant",
            post(workspace_code_grant),
        )
        .route("/api/v1/tasks/{id}/workspace-proof", get(workspace_proof))
        .route(
            "/api/v1/tasks/{id}/workspace-proof/{job}/close-unverified",
            post(close_unverified_code),
        )
        .route("/api/v1/workspaces/{seat}/windows", post(bind_windows))
        .route(
            "/api/v1/workspaces/{seat}/excel-comparison",
            post(configure_excel).delete(disable_excel),
        )
        .route(
            "/api/v1/workspaces/{seat}/browser-grant",
            post(workspace_browser_grant),
        )
        .route("/api/v1/preview-services", post(crate::previews::register))
        .route(
            "/api/v1/workspaces/{seat}/previews",
            get(crate::previews::directory),
        )
        .route(
            "/api/v1/workspaces/{seat}/preview-viewers",
            get(crate::previews::candidates),
        )
        .route(
            "/api/v1/preview-services/{id}/budget",
            get(crate::previews::budget),
        )
        .route(
            "/api/v1/preview-services/{id}/launch",
            post(crate::previews::launch),
        )
        .route(
            "/api/v1/preview-services/{id}/revoke",
            post(crate::previews::revoke),
        )
        .route(
            "/api/v1/preview-services/{id}/viewers/{viewer}",
            delete(crate::previews::remove_viewer),
        )
        .route(
            "/api/v1/workspaces/{seat}/leases/{lease}/release",
            post(release_workspace),
        )
        .route("/api/v1/workspaces/{seat}/archive", post(retire_workspace))
        .route("/api/v1/workspaces/{seat}/restore", post(restore_workspace))
        .route("/api/v1/access/{kind}/{id}/revoke", post(revoke))
        .route("/api/v1/seats/{id}/requesters", post(requester_grant))
        .route("/api/v1/task-board", get(task_board))
        .route("/api/v1/task-board/lanes", get(task_lanes))
        .route("/api/v1/tasks", get(tasks).post(assign))
        .route("/api/v1/routed-tasks", post(route_task))
        .merge(queue_relationship::routes())
        .merge(linear_assignees::routes())
        .route(
            "/api/v1/seats/{id}/routing",
            axum::routing::put(configure_routing),
        )
        .route("/api/v1/tasks/{id}", get(detail))
        .route(
            "/api/v1/tasks/{id}/receipts/{attempt}/restore-review",
            post(restore_review),
        )
        .route("/api/v1/tasks/{id}/change", post(change))
        .route(
            "/api/v1/tasks/{id}/follow-ups",
            get(earlier_follow_ups).post(follow_up),
        )
        .route("/api/v1/tasks/{id}/tracker-choices", get(tracker_choices))
        .route(
            "/api/v1/tasks/{id}/issue-publication",
            get(issue_publication).post(propose_issue),
        )
        .route(
            "/api/v1/tasks/{id}/issue-publication/decline",
            post(decline_issue),
        )
        .route(
            "/api/v1/tasks/{id}/tracker",
            get(tracker_health).post(link_tracker),
        )
        .route("/api/v1/tasks/{id}/verify-outcome", post(verify_outcome))
        .route("/api/v1/tasks/{id}/events", get(events))
        .route("/api/v1/commitments", get(commitments).post(commit))
        .route("/api/v1/commitments/{id}/tasks", get(commitment_tasks))
        .route("/api/v1/commitment-board", get(commitment_board))
        .route("/api/v1/decisions", get(decisions))
        .route("/api/v1/employee-requests", get(employee_requests))
        .route(
            "/api/v1/employee-requests/{id}/respond",
            post(respond_to_employee_request),
        )
        .route("/api/v1/role-templates", get(role_templates))
        .route("/api/v1/roles", post(publish_role))
        .route("/api/v1/roles/{role}/{digest}", get(export_role))
        .route("/api/v1/seats/{id}/role", post(pin_role))
        .route("/api/v1/seats/{id}/directory", post(directory_visibility))
        .route("/api/v1/seats/{id}/pause", post(pause))
        .route("/api/v1/tasks/{id}/review", get(pending_review))
        .route("/api/v1/proposals/{id}/approve", post(approve))
        .route("/api/v1/attempts/{id}/reconcile", post(reconcile))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .route(
            "/api/v1/modules",
            post(crate::modules::stage).layer(DefaultBodyLimit::max(1024 * 1024)),
        )
        .route(
            "/api/v1/artifacts",
            post(crate::artifacts::upload).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .layer(axum::Extension(artifacts))
        .layer(axum::Extension(CredentialKey(key)))
        .with_state(store)
}

pub(crate) enum ApiError {
    Unauthenticated,
    SearchBusy,
    SourcePreviewTimeout,
    BadInput(&'static str),
    ModelReply(&'static str),
    Interview(&'static str, &'static str),
    Store(Error),
}

impl From<Error> for ApiError {
    fn from(value: Error) -> Self {
        Self::Store(value)
    }
}

impl ApiError {
    pub(crate) fn storage_unavailable(&self) -> bool {
        matches!(self, Self::Store(Error::Db(_) | Error::Migration(_)))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::SourcePreviewTimeout => (
                StatusCode::GATEWAY_TIMEOUT,
                "source_preview_timeout",
                "The source took too long to preview. Try again.",
            ),
            Self::SearchBusy => return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER,"1")],
                Json(json!({"error":{"code":"search_busy","message":"Search is busy. Try again shortly."}})),
            ).into_response(),
            Self::Unauthenticated | Self::Store(Error::MobileSessionEnded) => (
                StatusCode::UNAUTHORIZED,
                "unauthenticated",
                "A valid local session is required.",
            ),
            Self::BadInput(detail) => (StatusCode::BAD_REQUEST, "bad_request", detail),
            Self::ModelReply(message) => (StatusCode::CONFLICT, "model_reply_invalid", message),
            Self::Interview(code, message) => (StatusCode::CONFLICT, code, message),
            Self::Store(Error::Denied) => (
                StatusCode::FORBIDDEN,
                "forbidden",
                "You do not have permission for this operation.",
            ),
            Self::Store(Error::NotFound) => (
                StatusCode::NOT_FOUND,
                "not_found",
                "This item is not available.",
            ),
            Self::Store(Error::Conflict(detail)) => (StatusCode::CONFLICT, "conflict", detail),
            Self::Store(Error::ModelUnavailable) => (
                StatusCode::CONFLICT,
                "model_unavailable",
                "The assigned model is unavailable. Check the connection and role replay.",
            ),
            Self::Store(Error::Invalid(_))
            | Self::Store(Error::Finding(_))
            | Self::Store(Error::Domain(_))
            | Self::Store(Error::Json(_)) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_input",
                "The requested operation or input is not valid.",
            ),
            Self::Store(_) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "storage_unavailable",
                "The operation could not be saved.",
            ),
        };
        (
            status,
            Json(json!({"error":{"code":code,"message":message}})),
        )
            .into_response()
    }
}

pub(crate) fn actor_token(headers: &HeaderMap) -> Result<&str, ApiError> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or(ApiError::Unauthenticated)
}

pub(crate) async fn actor(store: &Store, headers: &HeaderMap) -> Result<Human, ApiError> {
    store
        .authenticate(actor_token(headers)?)
        .await
        .map_err(|err| match err {
            Error::Denied => ApiError::Unauthenticated,
            _ => ApiError::Store(err),
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    revision: i64,
}

async fn handoff(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<openemployee_store::Handoff>,
) -> Result<(StatusCode, Json<openemployee_store::TaskView>), ApiError> {
    let person = actor(&store, &headers).await?;
    let key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .ok_or(ApiError::BadInput("Provide an Idempotency-Key."))?;
    let task = store.handoff(&person, id, input, key).await?;
    Ok((StatusCode::CREATED, Json(task)))
}

async fn correct(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<openemployee_store::Correction>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let note = store
        .correct(&actor(&store, &headers).await?, id, input)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({"id":note}))))
}

async fn revoke_feedback(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .revoke_feedback(&actor(&store, &headers).await?, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct StandbyQuery {
    #[serde(default)]
    q: String,
}

async fn standbys(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Query(query): Query<StandbyQuery>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .standbys(&actor(&store, &headers).await?, id, &query.q)
            .await?,
    ))
}

async fn set_standby(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<openemployee_store::StandbyRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    Ok((
        StatusCode::CREATED,
        Json(
            store
                .set_standby(&actor(&store, &headers).await?, id, input)
                .await?,
        ),
    ))
}

async fn withdraw_standby(
    State(store): State<Store>,
    Path((id, rule)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .withdraw_standby(&actor(&store, &headers).await?, id, rule)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn retry_task(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<Revision>,
) -> Result<StatusCode, ApiError> {
    store
        .retry_held(&actor(&store, &headers).await?, id, input.revision)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReportRetry {
    revision: i64,
    receipt: Uuid,
}

async fn retry_report(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<ReportRetry>,
) -> Result<StatusCode, ApiError> {
    store
        .retry_report(
            &actor(&store, &headers).await?,
            id,
            input.revision,
            input.receipt,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn fulfill(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<Revision>,
) -> Result<StatusCode, ApiError> {
    store
        .fulfill_commitment(&actor(&store, &headers).await?, id, input.revision)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn workspace(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<openemployee_store::WorkspaceView>, ApiError> {
    Ok(Json(
        store
            .workspace(&actor(&store, &headers).await?, seat)
            .await?,
    ))
}

async fn workspace_handoff(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(store.workspace_handoff(&who, seat).await?),
    ))
}

async fn workspace_status(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(store.workspace_status(&who, seat).await?),
    ))
}

async fn wake_workspace(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<openemployee_store::WorkspaceRequest>,
) -> Result<(StatusCode, Json<openemployee_store::WorkspaceLeaseView>), ApiError> {
    let lease = store
        .request_workspace(&actor(&store, &headers).await?, seat, body)
        .await?;
    Ok((StatusCode::ACCEPTED, Json(lease)))
}

async fn release_workspace(
    State(store): State<Store>,
    Path((seat, lease)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .release_workspace(&actor(&store, &headers).await?, seat, lease)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArchiveWorkspace {
    days: Option<i32>,
    review: Option<openemployee_store::RetirementReview>,
}

async fn retire_workspace(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<ArchiveWorkspace>,
) -> Result<StatusCode, ApiError> {
    store
        .retire_reviewed(
            &actor(&store, &headers).await?,
            seat,
            body.days.unwrap_or(30),
            body.review,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreWorkspace {
    review: Option<openemployee_store::RetirementReview>,
}

async fn restore_workspace(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<StatusCode, ApiError> {
    // A bodyless request remains valid for existing API clients. Never drop
    // a supplied confirmation because its content type was omitted.
    let review = if body.is_empty() {
        None
    } else {
        serde_json::from_slice::<RestoreWorkspace>(&body)
            .map_err(|_| ApiError::BadInput("Invalid restore confirmation."))?
            .review
    };
    store
        .restore_reviewed(&actor(&store, &headers).await?, seat, review)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompanyBudget {
    daily_ceiling: i64,
}

async fn session_info(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    Ok(Json(store.session_profile(&human).await?))
}

async fn usage_scopes(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store.usage_scopes(&actor(&store, &headers).await?).await?,
    ))
}

async fn usage(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(query): Query<openemployee_store::UsageQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let report = store
        .usage_report(&actor(&store, &headers).await?, query)
        .await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(report)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoTaskQuery {}

async fn task_usage(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(_): Query<NoTaskQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let report = store
        .task_usage(&actor(&store, &headers).await?, id)
        .await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(report)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RateChange {
    expected_revision: i64,
    rates: Option<openemployee_store::ModelRates>,
}

async fn model_rates(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<openemployee_store::RateVersion>, ApiError> {
    Ok(Json(
        store
            .model_rates(&actor(&store, &headers).await?, id, None)
            .await?,
    ))
}

async fn update_rates(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(config): Json<RateChange>,
) -> Result<Json<openemployee_store::RateVersion>, ApiError> {
    Ok(Json(
        store
            .model_rates(
                &actor(&store, &headers).await?,
                id,
                Some((config.expected_revision, config.rates)),
            )
            .await?,
    ))
}

async fn company_spend(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<openemployee_store::SpendView>, ApiError> {
    Ok(Json(
        store.company_spend(&actor(&store, &headers).await?).await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedBudget<T> {
    expected: Option<T>,
    value: T,
}

async fn reviewed_company_budget(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(body): Json<ReviewedBudget<i64>>,
) -> Result<StatusCode, ApiError> {
    store
        .set_company_budget(
            &actor(&store, &headers).await?,
            body.value,
            openemployee_store::BudgetGuard::Reviewed(body.expected),
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn reviewed_seat_budget(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(seat): Path<Uuid>,
    Json(body): Json<ReviewedBudget<openemployee_store::SeatBudget>>,
) -> Result<StatusCode, ApiError> {
    store
        .set_seat_budget(
            &actor(&store, &headers).await?,
            seat,
            body.value,
            openemployee_store::BudgetGuard::Reviewed(body.expected),
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn company_budget(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(config): Json<CompanyBudget>,
) -> Result<StatusCode, ApiError> {
    store
        .company_budget(&actor(&store, &headers).await?, config.daily_ceiling)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn seat_budget(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(config): Json<openemployee_store::SeatBudget>,
) -> Result<StatusCode, ApiError> {
    store
        .seat_budget(&actor(&store, &headers).await?, id, config)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn discovery(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<openemployee_store::DiscoveryStatus>, ApiError> {
    Ok(Json(
        store
            .discovery(&actor(&store, &headers).await?, id, None)
            .await?,
    ))
}

async fn configure_discovery(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(config): Json<openemployee_store::DiscoveryConfig>,
) -> Result<Json<openemployee_store::DiscoveryStatus>, ApiError> {
    Ok(Json(
        store
            .discovery(&actor(&store, &headers).await?, id, Some(config))
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InterruptionRule {
    expected: Option<i16>,
    #[serde(deserialize_with = "Option::deserialize")]
    threshold: Option<i16>,
}

async fn interruptions(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(rule): Json<InterruptionRule>,
) -> Result<StatusCode, ApiError> {
    store
        .set_interrupt_priority(
            &actor(&store, &headers).await?,
            id,
            rule.expected,
            rule.threshold,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Priority {
    revision: i64,
    priority: i16,
}

async fn task_priority(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(config): Json<Priority>,
) -> Result<StatusCode, ApiError> {
    store
        .set_priority(
            &actor(&store, &headers).await?,
            id,
            config.revision,
            config.priority,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutcomeInput {
    revision: i64,
    result: Option<String>,
    file: Option<openemployee_store::result_files::Selection>,
}

async fn verify_outcome(
    State(store): State<Store>,
    axum::Extension(files): axum::Extension<crate::artifacts::Artifacts>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<OutcomeInput>,
) -> Result<StatusCode, ApiError> {
    let human = actor(&store, &headers).await?;
    if let Some(file) = body.file.as_ref() {
        crate::artifacts::check_result_bytes(&store, &human, &files, id, file).await?;
    }
    store
        .verify_selected_outcome(
            &human,
            id,
            body.revision,
            body.result.as_deref(),
            body.file.as_ref(),
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn ready(State(store): State<Store>) -> Result<Json<Value>, ApiError> {
    store.ready().await?;
    Ok(Json(json!({"ready": true})))
}

async fn revoke(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((kind, id)): Path<(openemployee_store::Revocable, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let human = actor(&store, &headers).await?;
    store.revoke(&human, kind, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectoryPage {
    after: Option<Uuid>,
    limit: Option<u32>,
}

async fn seats(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(page): Query<DirectoryPage>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let (items, next_after) = store
        .directory_page(&who, page.after, page.limit.unwrap_or(1000))
        .await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"items":items,"next_after":next_after})),
    ))
}

#[derive(Deserialize)]
struct Page {
    before: Option<Uuid>,
    limit: Option<u32>,
}

// The original v1 schemas reject unknown fields. Expanded counts and the
// list fingerprint must be requested on every page of a selection.
fn original_counts(counts: &openemployee_store::TaskBoardCounts) -> Value {
    json!({"all":counts.all,"open":counts.open,"review":counts.review,"done":counts.done})
}

async fn task_board(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(query): Query<openemployee_store::TaskBoardQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let expanded = query.snapshot;
    let board = store.task_board(&who, query).await?;
    let body = if expanded {
        Json(board).into_response()
    } else {
        Json(json!({"items":board.items,"next_before":board.next_before,
            "counts":original_counts(&board.counts)}))
        .into_response()
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], body))
}

async fn task_lanes(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(query): Query<openemployee_store::TaskLanesQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let expanded = query.snapshot;
    let lanes = store.task_lanes(&who, query).await?;
    let body = if expanded {
        Json(lanes).into_response()
    } else {
        Json(json!({"lanes":lanes.lanes,"snapshot":lanes.snapshot,
            "counts":original_counts(&lanes.counts)}))
        .into_response()
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], body))
}

async fn tasks(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    let limit = page.limit.unwrap_or(25).clamp(1, 100);
    let items = store.list_tasks(&who, page.before, limit).await?;
    let next = if items.len() == limit as usize {
        items.last().map(|row| row.id)
    } else {
        None
    };
    Ok(Json(json!({"items":items,"next_before":next})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewTask {
    seat_id: Uuid,
    title: String,
    input: Value,
}

async fn configure_routing(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(seat): Path<Uuid>,
    Json(config): Json<openemployee_store::routing::Configure>,
) -> Result<StatusCode, ApiError> {
    store
        .configure_routing(&actor(&store, &headers).await?, seat, config)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn assignment_key(headers: &HeaderMap) -> Result<&str, ApiError> {
    headers
        .get("idempotency-key")
        .and_then(|header| header.to_str().ok())
        .ok_or(ApiError::BadInput("An Idempotency-Key header is required."))
}

async fn route_task(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(task): Json<openemployee_store::routing::Request>,
) -> Result<(StatusCode, Json<openemployee_store::TaskView>), ApiError> {
    let who = actor(&store, &headers).await?;
    let accepted = store
        .route_request(&who, task, assignment_key(&headers)?)
        .await;
    if matches!(accepted, Err(Error::Denied)) {
        // A sign-in may have ended while the queue waited for a slot.
        // Distinguish it from an operation denied to a still-valid user.
        actor(&store, &headers).await?;
    }
    Ok((StatusCode::ACCEPTED, Json(accepted?)))
}

async fn assign(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(task): Json<NewTask>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let who = actor(&store, &headers).await?;
    let key = assignment_key(&headers)?;
    let accepted = store
        .submit(&who, task.seat_id, &task.title, task.input, key)
        .await?;
    Ok((StatusCode::ACCEPTED, Json(json!(accepted))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FollowUpCursor {
    before: Uuid,
}

async fn earlier_follow_ups(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(cursor): Query<FollowUpCursor>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let (links, next_before) = store.earlier_follow_ups(&who, id, cursor.before).await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({"links": links, "next_before": next_before})),
    ))
}

async fn follow_up(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Json(input): Json<openemployee_store::FollowUp>,
) -> Result<(StatusCode, Json<openemployee_store::TaskView>), ApiError> {
    let actor = actor(&store, &headers).await?;
    let created = store
        .follow_up(&actor, task, input, assignment_key(&headers)?)
        .await?;
    Ok((StatusCode::ACCEPTED, Json(created)))
}

async fn restore_review(
    State(store): State<Store>,
    Path((task, attempt)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(input): Json<Revision>,
) -> Result<(StatusCode, Json<openemployee_store::TaskView>), ApiError> {
    let who = actor(&store, &headers).await?;
    let correction = store
        .request_review_correction(&who, task, input.revision, attempt)
        .await?;
    Ok((StatusCode::OK, Json(correction)))
}

async fn detail(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let mut requested = headers.get_all("x-openemployee-result-delivery").iter();
    let include_delivery =
        requested.next().is_some_and(|value| value == "include") && requested.next().is_none();
    let detail = store
        .detail_with_delivery(&who, id, include_delivery)
        .await?;
    let body = if headers
        .get("x-openemployee-result-file")
        .is_some_and(|v| v == "include")
    {
        json!({"detail":detail, "shared_file":detail.shared_file})
    } else {
        json!(detail)
    };
    let mut response = (
        [
            (header::CACHE_CONTROL, "private, no-store"),
            (
                header::VARY,
                "X-OpenEmployee-Result-File, X-OpenEmployee-Result-Delivery",
            ),
        ],
        Json(body),
    )
        .into_response();
    if detail.research_governing_changed {
        response.headers_mut().insert(
            "x-openemployee-brief-check",
            header::HeaderValue::from_static("governing_changed"),
        );
    }
    if let Some(limit) = detail.research_limit {
        response.headers_mut().insert(
            "x-openemployee-brief-limit",
            header::HeaderValue::from_static(limit),
        );
    }
    if let Some(check) = detail.research_selection {
        response.headers_mut().insert(
            "x-openemployee-brief-citations",
            header::HeaderValue::from_static(check),
        );
    }
    if include_delivery
        && let Some(value) = detail.result_delivery.as_deref()
        && let Ok(value) = header::HeaderValue::from_str(value)
    {
        response
            .headers_mut()
            .insert("x-openemployee-result-delivery", value);
    }
    Ok(response)
}

async fn pending_review(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let proposal = store
        .detail(&who, id)
        .await?
        .review
        .ok_or(Error::NotFound)?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(crate::review::Review::from_proposal(id, proposal)),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewInput {
    digest: String,
}

async fn approve(
    State(store): State<Store>,
    axum::Extension(key): axum::Extension<CredentialKey>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(review): Json<ReviewInput>,
) -> Result<StatusCode, ApiError> {
    let who = actor(&store, &headers).await?;
    store
        .approve_with_assignment_read(&who, id, &review.digest, async |access, effect| {
            crate::execute::check_assigned_comment(access, effect, key.0.as_deref(), || async {
                store
                    .pending_assignment_read(&who, id, &review.digest, access, effect)
                    .await
                    .unwrap_or(false)
            })
            .await
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn reconcile(
    State(store): State<Store>,
    axum::Extension(key): axum::Extension<CredentialKey>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    let verified = if store.require_fixture().await.is_ok() {
        store.reconcile_fixture(&who, id).await?
    } else {
        crate::execute::Runtime::new(std::time::Duration::from_secs(20))
            .map_err(|_| ApiError::BadInput("The readback client could not start."))?
            .reconcile(&store, &who, id, key.0.as_deref())
            .await?
    };
    Ok(Json(json!({"verified":verified})))
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum TaskChange {
    Revise {
        revision: i64,
        title: String,
        input: Value,
    },
    Cancel {
        revision: i64,
    },
    Close {
        revision: i64,
        note: String,
    },
    Transfer {
        revision: i64,
        seat_id: Uuid,
    },
}

async fn change(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Json(action): Json<TaskChange>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    match action {
        TaskChange::Revise {
            revision,
            title,
            input,
        } => {
            store.revise(&who, task, revision, &title, input).await?;
        }
        TaskChange::Cancel { revision } => store.cancel(&who, task, revision).await?,
        TaskChange::Close { revision, note } => {
            store.close_manually(&who, task, revision, &note).await?
        }
        TaskChange::Transfer { revision, seat_id } => {
            store.transfer(&who, task, seat_id, revision).await?
        }
    }
    Ok(Json(json!(store.detail(&who, task).await?)))
}

async fn decisions(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(query): Query<openemployee_store::decisions::Query>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let page = store.decisions(&who, query).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(page)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmployeeRequestCursor {
    after: Option<Uuid>,
}

async fn employee_requests(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(cursor): Query<EmployeeRequestCursor>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let page = store.employee_requests(&who, cursor.after).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(page)))
}

async fn respond_to_employee_request(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(response): Json<openemployee_store::EmployeeResponse>,
) -> Result<StatusCode, ApiError> {
    let who = actor(&store, &headers).await?;
    let key = card_key(&headers)?;
    store
        .respond_to_employee_request(&who, id, key, response)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn card_key(headers: &HeaderMap) -> Result<Uuid, ApiError> {
    let mut keys = headers.get_all("idempotency-key").iter();
    keys.next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .filter(|key| !key.is_nil() && keys.next().is_none())
        .ok_or(ApiError::BadInput("Provide one UUID Idempotency-Key."))
}

async fn commitment_board(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(query): Query<openemployee_store::CommitmentBoardQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let board = store.commitment_board(&who, query).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(board)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkedTaskPage {
    revision: i64,
    after: Option<Uuid>,
}

async fn commitment_tasks(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<LinkedTaskPage>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let page = store
        .commitment_tasks(&who, id, query.revision, query.after)
        .await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(page)))
}

async fn commitments(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(json!({"items":store.commitments(&who).await?})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PromiseRequest {
    task_id: Uuid,
    outcome: String,
    due_at: DateTime<Utc>,
}

async fn commit(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(body): Json<PromiseRequest>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(json!(
        store
            .create_commitment(&who, body.task_id, &body.outcome, body.due_at)
            .await?
    )))
}

async fn role_templates(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let can_publish = store.can_publish_roles(&who).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"can_publish":can_publish,"items":seat_setup::templates()})),
    ))
}

async fn publish_role(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(pack): Json<RolePack>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(json!({"digest":store.publish_role(&who,pack).await?})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PauseRequest {
    paused: bool,
    expected_revision: Option<i64>,
}

async fn pause(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(seat): Path<Uuid>,
    Json(body): Json<PauseRequest>,
) -> Result<StatusCode, ApiError> {
    let who = actor(&store, &headers).await?;
    store
        .set_seat_pause(&who, seat, body.paused, body.expected_revision)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct EventCursor {
    after: Option<i64>,
}

async fn events(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Query(query): Query<EventCursor>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let mut after = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<i64>().ok())
        .or(query.after)
        .unwrap_or(0)
        .max(0);
    let initial = store.events_after(&who, task, after).await?;
    let stream = async_stream::stream! {
        let mut batch=initial;
        loop {
            for item in batch {
                after=item.seq;
                if let Ok(event)=Event::default().id(item.seq.to_string()).event("status").json_data(item) {
                    yield Ok::<Event,std::convert::Infallible>(event);
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let Ok(active)=actor(&store,&headers).await else { break };
            let Ok(next)=store.events_after(&active,task,after).await else { break };
            batch=next;
        }
    };
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}
#[derive(Clone)]
pub(crate) struct CredentialKey(pub Option<std::sync::Arc<openemployee_store::Keyring>>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Label {
    label: String,
}

async fn add_team(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(body): Json<Label>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(json!(store.add_team(&who, &body.label).await?)))
}

async fn list_teams(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(json!({"items":store.teams(&who).await?})))
}

async fn employee(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(body): Json<Label>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(json!(store.add_employee(&who, &body.label).await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Membership {
    employee_id: Uuid,
    role: String,
}

async fn membership(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(team): Path<Uuid>,
    Json(body): Json<Membership>,
) -> Result<StatusCode, ApiError> {
    let who = actor(&store, &headers).await?;
    store
        .add_membership(&who, body.employee_id, team, &body.role)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn issue_session(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(employee): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"token":store.employee_session(&who,employee).await?})),
    ))
}

async fn register_connection(
    State(store): State<Store>,
    axum::Extension(key): axum::Extension<CredentialKey>,
    headers: HeaderMap,
    Json(body): Json<openemployee_store::NewConnection>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    if body.provider == "http.openapi" {
        return Err(ApiError::BadInput(
            "Select operations through /connections/openapi.",
        ));
    }
    Ok(Json(json!(
        store
            .register_connection(&who, body, key.0.as_deref())
            .await?
    )))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetConnection {
    preset: openemployee_domain::presets::Preset,
    label: String,
    team_id: Option<Uuid>,
    endpoint: Option<String>,
    credential: Option<String>,
}

async fn register_preset(
    State(store): State<Store>,
    axum::Extension(key): axum::Extension<CredentialKey>,
    headers: HeaderMap,
    Json(body): Json<PresetConnection>,
) -> Result<Json<openemployee_store::ConnectionView>, ApiError> {
    let human = actor(&store, &headers).await?;
    let endpoint = body
        .endpoint
        .or_else(|| body.preset.default_endpoint().map(str::to_owned))
        .ok_or(ApiError::BadInput(
            "Provide the connection's approved base URL.",
        ))?;
    let response = store
        .register_connection(
            &human,
            openemployee_store::NewConnection {
                team_id: body.team_id,
                label: body.label,
                provider: body.preset.provider().into(),
                endpoint,
                credential: body.credential,
                operations: body.preset.operations(),
            },
            key.0.as_deref(),
        )
        .await?;
    Ok(Json(response))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    team_id: Uuid,
    grant: openemployee_domain::Grant,
}

async fn register_binding(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(body): Json<Binding>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(
        json!({"id":store.allow_binding(&who,body.team_id,body.grant).await?}),
    ))
}

async fn register_model(
    State(store): State<Store>,
    axum::Extension(key): axum::Extension<CredentialKey>,
    headers: HeaderMap,
    Json(body): Json<openemployee_store::RegisterModel>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(json!(
        store.register_model(&who, body, key.0.as_deref()).await?
    )))
}

async fn list_models(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(json!({"items":store.catalog(&who).await?})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupQuery {
    team_id: Option<Uuid>,
    practice: Option<String>,
}

async fn seat_tools(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(seat): Path<Uuid>,
    Query(query): Query<openemployee_store::tool_catalog::Search>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let page = store.seat_tools(&who, seat, query).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(page)))
}

async fn mcp_tools(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(seat): Path<Uuid>,
    Query(query): Query<openemployee_store::mcp_access::Query>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let page = store.mcp_tools(&who, seat, query).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(page)))
}

async fn set_mcp_tools(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(seat): Path<Uuid>,
    Json(change): Json<openemployee_store::mcp_access::Change>,
) -> Result<StatusCode, ApiError> {
    let who = actor(&store, &headers).await?;
    store.set_mcp_tools(&who, seat, change).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn seat_setup_options(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(query): Query<SetupQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let mut options = store.seat_setup_options(&who, query.team_id).await?;
    if let Some(digest) = query.practice {
        let role = options["roles"]
            .as_array()
            .and_then(|roles| roles.iter().find(|role| role["digest"] == digest))
            .and_then(|role| role["role"].as_str())
            .ok_or(Error::NotFound)?;
        options["practice"] = seat_setup::examples(role, &digest);
    }
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(options)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupBody {
    #[serde(default)]
    start_paused: Option<bool>,
    #[serde(flatten)]
    deploy: openemployee_store::Deploy,
}

async fn deploy(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(body): Json<SetupBody>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    let mut keys = headers.get_all("idempotency-key").iter();
    let Some(key) = keys.next() else {
        if body.start_paused.is_some() {
            return Err(ApiError::BadInput(
                "Provide an Idempotency-Key for reviewed setup.",
            ));
        }
        return Ok(Json(json!({"id":store.deploy(&who,body.deploy).await?})));
    };
    let key = key
        .to_str()
        .ok()
        .filter(|_| keys.next().is_none())
        .ok_or(ApiError::BadInput("Provide one Idempotency-Key."))?;
    Ok(Json(
        store
            .setup_seat(&who, body.deploy, body.start_paused.unwrap_or(false), key)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequesterGrant {
    employee_id: Uuid,
    allowed: bool,
}

async fn requester_grant(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(seat): Path<Uuid>,
    Json(body): Json<RequesterGrant>,
) -> Result<StatusCode, ApiError> {
    let who = actor(&store, &headers).await?;
    store
        .set_requester(&who, seat, body.employee_id, body.allowed)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReaderPage {
    connection_id: Option<Uuid>,
    after: Option<Uuid>,
    limit: Option<u32>,
}

async fn linear_readers(
    State(store): State<Store>,
    headers: HeaderMap,
    query: Result<Query<ReaderPage>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let response = async {
        let who = actor(&store, &headers).await?;
        let Query(page) =
            query.map_err(|_| ApiError::BadInput("Invalid Linear connection page."))?;
        let (items, next) = store
            .linear_readers(
                &who,
                page.connection_id,
                page.after,
                page.limit.unwrap_or(50),
            )
            .await?;
        Ok::<_, ApiError>(Json(
            json!({"actor_id":who.id(),"items":items,"next_after":next}),
        ))
    }
    .await;
    ([(header::CACHE_CONTROL, "private, no-store")], response).into_response()
}

async fn inbox_connections(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    let limit = page.limit.unwrap_or(20).clamp(1, 50);
    let items = store
        .inbox_connections(&actor(&store, &headers).await?, page.before, limit)
        .await?;
    let next = items
        .last()
        .filter(|_| items.len() == limit as usize)
        .map(|row| row.id);
    Ok(Json(json!({"items":items,"next_before":next})))
}

async fn inbox_choices(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(connection): Path<Uuid>,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    let limit = page.limit.unwrap_or(20).clamp(1, 50);
    let items = store
        .inbox_choices(
            &actor(&store, &headers).await?,
            connection,
            page.before,
            limit,
        )
        .await?;
    let next = items
        .last()
        .filter(|_| items.len() == limit as usize)
        .map(|row| row.id);
    Ok(Json(json!({"items":items,"next_before":next})))
}

async fn bind_inbox(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<openemployee_store::InboxConfig>,
) -> Result<Json<Value>, ApiError> {
    let id = store
        .configure_inbox(&actor(&store, &headers).await?, connection, input)
        .await?;
    Ok(Json(json!({"id":id})))
}

async fn inbox_status(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Option<openemployee_store::InboxStatus>>, ApiError> {
    Ok(Json(
        store
            .inbox_status(&actor(&store, &headers).await?, connection)
            .await?,
    ))
}

async fn remove_inbox(
    State(store): State<Store>,
    Path((connection, id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .remove_inbox(&actor(&store, &headers).await?, connection, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pause_inbox(
    State(store): State<Store>,
    Path((connection, id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .pause_inbox(&actor(&store, &headers).await?, connection, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn resume_inbox(
    State(store): State<Store>,
    Path((connection, id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .resume_inbox(&actor(&store, &headers).await?, connection, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn issue_publication(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<openemployee_store::IssuePublication>, ApiError> {
    Ok(Json(
        store
            .issue_publication(&actor(&store, &headers).await?, task)
            .await?,
    ))
}

async fn propose_issue(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<openemployee_store::PublishIssue>,
) -> Result<StatusCode, ApiError> {
    store
        .propose_issue(&actor(&store, &headers).await?, task, body)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn decline_issue(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<openemployee_store::PendingIssue>,
) -> Result<StatusCode, ApiError> {
    store
        .decline_issue(&actor(&store, &headers).await?, task, input)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn tracker_choices(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Vec<openemployee_store::TrackerChoice>>, ApiError> {
    Ok(Json(
        store
            .tracker_choices(&actor(&store, &headers).await?, task)
            .await?,
    ))
}

async fn tracker_health(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Option<openemployee_store::TrackerHealth>>, ApiError> {
    Ok(Json(
        store
            .tracker_health(&actor(&store, &headers).await?, task)
            .await?,
    ))
}

async fn link_tracker(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<openemployee_store::Track>,
) -> Result<StatusCode, ApiError> {
    store
        .link_tracker(&actor(&store, &headers).await?, task, body)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn bind_tracker(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<openemployee_store::TrackerBinding>,
) -> Result<StatusCode, ApiError> {
    store
        .bind_tracker_assignee(&actor(&store, &headers).await?, connection, body)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn seat_facts(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Vec<openemployee_store::Fact>>, ApiError> {
    Ok(Json(
        store
            .seat_facts(&actor(&store, &headers).await?, seat)
            .await?,
    ))
}

async fn record_fact(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<openemployee_store::RecordFact>,
) -> Result<(StatusCode, Json<openemployee_store::Fact>), ApiError> {
    let fact = store
        .record_fact(&actor(&store, &headers).await?, task, input)
        .await?;
    Ok((StatusCode::CREATED, Json(fact)))
}

async fn learning(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let view = store
        .learning(&actor(&store, &headers).await?, task)
        .await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(view)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MethodSubject {
    revision: i64,
    seat_id: Uuid,
    subject: String,
}

async fn find_methods(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<MethodSubject>,
) -> Result<Response, ApiError> {
    let human = actor(&store, &headers).await?;
    let result = store
        .find_methods(&human, task, input.seat_id, input.revision, &input.subject)
        .await?;
    Ok(checked_projection(&headers, result))
}

async fn task_method_record(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let human = actor(&store, &headers).await?;
    let result = store.task_method_record(&human, task).await?;
    Ok(checked_projection(&headers, result))
}

pub(crate) fn checked_projection(headers: &HeaderMap, result: Value) -> Response {
    let stamp = openemployee_domain::sha256(&openemployee_domain::canonical_json(&result));
    let tag = format!("\"{stamp}\"");
    let private = [(header::CACHE_CONTROL, "private, no-store")];
    if headers.contains_key(header::IF_MATCH) {
        let status = if headers
            .get_all(header::IF_MATCH)
            .iter()
            .all(|expected| expected == tag.as_str())
        {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::PRECONDITION_FAILED
        };
        return (status, private).into_response();
    }
    (private, [(header::ETAG, tag)], Json(result)).into_response()
}

async fn review_learning(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<openemployee_store::LearningAction>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    use openemployee_store::LearningResult;
    let human = actor(&store, &headers).await?;
    let result = store.review_learning(&human, task, input).await?;
    Ok(match result {
        LearningResult::Draft { id, created } => (
            if created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            },
            Json(json!({"id":id})),
        ),
        LearningResult::Replay(run) => (
            StatusCode::OK,
            Json(crate::replay::evaluate_skill(&store, &human, *run).await?),
        ),
        LearningResult::Updated => (StatusCode::OK, Json(json!({}))),
    })
}

async fn seat_skills(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Vec<openemployee_store::SkillVersion>>, ApiError> {
    Ok(Json(
        store
            .seat_skills(&actor(&store, &headers).await?, seat)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillReview {
    auto_promote: bool,
}

async fn skill_review(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<SkillReview>,
) -> Result<StatusCode, ApiError> {
    store
        .set_skill_review(&actor(&store, &headers).await?, seat, input.auto_promote)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn suggest_skill(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<openemployee_store::NewSkill>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let id = store
        .suggest_skill(&actor(&store, &headers).await?, task, input)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({"id":id}))))
}

async fn draft_skill(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<openemployee_store::DraftSkill>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (id, created) = store
        .draft_skill(&actor(&store, &headers).await?, task, input)
        .await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(json!({"id":id})),
    ))
}

async fn pin_skill(
    State(store): State<Store>,
    Path((seat, name)): Path<(Uuid, String)>,
    headers: HeaderMap,
    Json(pin): Json<openemployee_store::SkillPin>,
) -> Result<StatusCode, ApiError> {
    store
        .pin_skill(&actor(&store, &headers).await?, seat, &name, pin)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillModel {
    profile: Uuid,
}

async fn replay_skill(
    State(store): State<Store>,
    Path((seat, skill)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(input): Json<SkillModel>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    Ok(Json(
        crate::replay::run_skill(&store, &human, seat, skill, input.profile).await?,
    ))
}

async fn export_role(
    State(store): State<Store>,
    Path((role, digest)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<RolePack>, ApiError> {
    Ok(Json(
        store
            .export_role(&actor(&store, &headers).await?, &role, &digest)
            .await?,
    ))
}

async fn pin_role(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Json(pin): Json<openemployee_store::RolePin>,
) -> Result<StatusCode, ApiError> {
    store
        .pin_role(&actor(&store, &headers).await?, seat, pin)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectoryVisibility {
    visible: bool,
    expected_revision: Option<i64>,
}

async fn directory_visibility(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<DirectoryVisibility>,
) -> Result<StatusCode, ApiError> {
    store
        .review_directory_visibility(
            &actor(&store, &headers).await?,
            seat,
            input.visible,
            input.expected_revision,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn source_rules(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<openemployee_store::SourceRules>, ApiError> {
    Ok(Json(
        store
            .source_rules(&actor(&store, &headers).await?, seat)
            .await?,
    ))
}
async fn set_source_rules(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<openemployee_store::UpdateSources>,
) -> Result<Json<openemployee_store::SourceRules>, ApiError> {
    Ok(Json(
        store
            .set_source_rules(&actor(&store, &headers).await?, seat, body)
            .await?,
    ))
}

async fn replay_model(
    State(store): State<Store>,
    Path(profile): Path<Uuid>,
    headers: HeaderMap,
    Json(suite): Json<crate::replay::ReplaySuite>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    Ok(Json(
        crate::replay::run(&store, &human, profile, suite).await?,
    ))
}

async fn model_recovery(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Query(_): Query<NoTaskQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let recovery = store
        .model_recovery(&actor(&store, &headers).await?, id)
        .await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(recovery),
    ))
}

async fn restart_model(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<openemployee_store::ModelRestart>,
) -> Result<StatusCode, ApiError> {
    store
        .restart_model(&actor(&store, &headers).await?, id, request)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn configure_excel(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Json(spec): Json<openemployee_store::ExcelComparison>,
) -> Result<Json<Value>, ApiError> {
    let id = store
        .configure_excel(&actor(&store, &headers).await?, seat, Some(spec))
        .await?;
    Ok(Json(json!({"id":id})))
}

async fn disable_excel(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .configure_excel(&actor(&store, &headers).await?, seat, None)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn bind_windows(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Json(binding): Json<openemployee_store::WindowsBinding>,
) -> Result<StatusCode, ApiError> {
    store
        .bind_windows(&actor(&store, &headers).await?, seat, binding)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn workspace_code_grant(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Json(grant): Json<openemployee_store::WorkspaceCodeGrant>,
) -> Result<StatusCode, ApiError> {
    store
        .grant_workspace_code(&actor(&store, &headers).await?, seat, grant)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn enable_cards(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Json(settings): Json<openemployee_store::CardSettings>,
) -> Result<StatusCode, ApiError> {
    store
        .configure_cards(&actor(&store, &headers).await?, connection, Some(settings))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn disable_cards(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .configure_cards(&actor(&store, &headers).await?, connection, None)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct RecipientSearch {
    #[serde(default)]
    q: String,
}

async fn card_recipients(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
    Query(search): Query<RecipientSearch>,
) -> Result<Json<Vec<openemployee_store::CardRecipient>>, ApiError> {
    Ok(Json(
        store
            .card_recipients(&actor(&store, &headers).await?, task, &search.q)
            .await?,
    ))
}

async fn withdraw_card(
    State(store): State<Store>,
    Path((task, card)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .withdraw_card(&actor(&store, &headers).await?, task, card)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn task_cards(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Vec<openemployee_store::CardEntry>>, ApiError> {
    Ok(Json(
        store
            .task_cards(&actor(&store, &headers).await?, task)
            .await?,
    ))
}

async fn issue_card(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<openemployee_store::CardIssue>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    let key = headers
        .contains_key("idempotency-key")
        .then(|| card_key(&headers))
        .transpose()?;
    let id = store.issue_card_once(&who, task, request, key).await?;
    Ok(Json(json!({"id":id})))
}

async fn issued_card(
    State(store): State<Store>,
    Path((task, key)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let who = actor(&store, &headers).await?;
    let id = store.issued_card(&who, task, key).await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({"id":id})),
    ))
}

async fn workspace_browser_grant(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Json(grant): Json<openemployee_store::WorkspaceCodeGrant>,
) -> Result<StatusCode, ApiError> {
    store
        .grant_workspace_browser(&actor(&store, &headers).await?, seat, grant)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn close_unverified_code(
    State(store): State<Store>,
    Path((task, job)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(input): Json<openemployee_store::CloseUnverified>,
) -> Result<StatusCode, ApiError> {
    store
        .close_unverified_code(&actor(&store, &headers).await?, task, job, input)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn workspace_proof(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Vec<openemployee_store::WorkspaceProof>>, ApiError> {
    Ok(Json(
        store
            .workspace_proof(&actor(&store, &headers).await?, task)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplyPage {
    before: Option<Uuid>,
}

async fn support_review(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Query(page): Query<ReplyPage>,
) -> Result<impl IntoResponse, ApiError> {
    let evidence = store
        .support_review(&actor(&store, &headers).await?, task, page.before, None)
        .await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(evidence),
    ))
}

async fn confirm_support(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Json(input): Json<openemployee_store::SupportConfirmation>,
) -> Result<impl IntoResponse, ApiError> {
    let evidence = store
        .support_review(&actor(&store, &headers).await?, task, None, Some(input))
        .await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(evidence),
    ))
}

async fn mail_evidence(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let evidence = store
        .mail_evidence(&actor(&store, &headers).await?, task)
        .await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(evidence),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenApiConnection {
    label: String,
    team_id: Option<Uuid>,
    endpoint: String,
    credential: Option<String>,
    document: Value,
    operations: Vec<openemployee_domain::openapi::Selection>,
}

async fn register_openapi(
    State(store): State<Store>,
    axum::Extension(key): axum::Extension<CredentialKey>,
    headers: HeaderMap,
    Json(input): Json<OpenApiConnection>,
) -> Result<Json<openemployee_store::ConnectionView>, ApiError> {
    let human = actor(&store, &headers).await?;
    if !store.is_admin(&human).await? {
        return Err(Error::Denied.into());
    }
    if !(1..=64).contains(&input.operations.len()) {
        return Err(ApiError::BadInput(
            "Select between one and 64 OpenAPI operations.",
        ));
    }
    let operations = input
        .operations
        .into_iter()
        .map(|selected| openemployee_domain::openapi::compile(&input.document, selected))
        .collect::<Result<Vec<_>, _>>()
        .map_err(Error::from)?;
    let connection = store
        .register_connection(
            &human,
            openemployee_store::NewConnection {
                team_id: input.team_id,
                label: input.label,
                provider: "http.openapi".into(),
                endpoint: input.endpoint,
                credential: input.credential,
                operations,
            },
            key.0.as_deref(),
        )
        .await?;
    Ok(Json(connection))
}
