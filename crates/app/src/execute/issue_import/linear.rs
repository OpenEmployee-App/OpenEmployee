//! These are broker-owned, read-only documents. The generic Linear tool
//! keeps its original, narrower query and never accepts a caller's GraphQL.
use super::{
    ApiError, CredentialKey, Duration, Extension, HeaderMap, Json, Observation, Runtime, State,
    Store, Value, actor, canonical_json, sha256,
};
use axum::extract::Path;
use openemployee_store::{Error, Track, TrackerFailure, issue_import::linear::Scope};
use reqwest::header;
use serde_json::json;
use uuid::Uuid;

pub(in crate::execute) const SETUP: &str = "query OpenEmployeeAssignmentScope($id: String!) { viewer { id active app isMe organization { id } } team(id: $id) { id key archivedAt organization { id } } }";
const REVIEW: &str = "query OpenEmployeeAssignmentReview($id: String!) { viewer { id active app isMe organization { id } } issue(id: $id) { id identifier title updatedAt archivedAt team { id key archivedAt organization { id } } state { id type } assignee { id active app organization { id } } } }";
const OWNER: &str = "query OpenEmployeeAssignmentOwner($id: String!) { viewer { id active app isMe organization { id } } issue(id: $id) { id identifier archivedAt team { id key archivedAt organization { id } } state { id type } assignee { id active app organization { id } } } }";

pub(in crate::execute) fn query(target: &str, review: bool) -> Value {
    json!({"query":if review {REVIEW} else {OWNER},"variables":{"id":target}})
}

fn current(data: &Value, team: &Value, scope: &Scope) -> bool {
    scope.valid()
        && current_user_and_team(
            data,
            team,
            scope.workspace_id,
            scope.reader_id,
            scope.team_id,
            &scope.team_key,
        )
}

pub(in crate::execute) fn current_user_and_team(
    data: &Value,
    team: &Value,
    workspace: Uuid,
    reader: Uuid,
    team_id: Uuid,
    team_key: &str,
) -> bool {
    let viewer = &data["viewer"];
    viewer["active"] == true
        && viewer["app"] == false
        && viewer["isMe"] == true
        && viewer["id"] == reader.to_string()
        && viewer["organization"]["id"] == workspace.to_string()
        && team["id"] == team_id.to_string()
        && team["key"] == team_key
        && team["organization"]["id"] == workspace.to_string()
        && team.get("archivedAt") == Some(&Value::Null)
}

pub(in crate::execute) fn data(body: &Value) -> Option<&Value> {
    if body
        .get("errors")
        .is_some_and(|errors| errors.as_array().is_none_or(|e| !e.is_empty()))
    {
        return None;
    }
    body.get("data").filter(|v| v.is_object())
}

pub(in crate::execute) fn throttled(body: &Value) -> bool {
    body["errors"].as_array().is_some_and(|errors| {
        errors
            .iter()
            .any(|error| error["extensions"]["code"] == "RATELIMITED")
    })
}

pub(in crate::execute) fn assignment(
    scope: &Scope,
    target: &str,
    body: &Value,
) -> Option<Option<String>> {
    let data = data(body)?;
    let item = data.get("issue")?;
    if !scope.allows(target) || !current(data, &item["team"], scope) {
        return None;
    }
    open_assignee(scope.workspace_id, target, item)
}

pub(in crate::execute) fn open_assignee(
    workspace: Uuid,
    target: &str,
    item: &Value,
) -> Option<Option<String>> {
    if !Track::valid_identity("linear", item["id"].as_str()?)
        || item["identifier"] != target
        || item.get("archivedAt") != Some(&Value::Null)
        || !Track::valid_identity("linear", item["state"]["id"].as_str()?)
        || !matches!(
            item["state"]["type"].as_str()?,
            "backlog" | "unstarted" | "started"
        )
    {
        return None;
    }
    let user = item.get("assignee")?;
    if user.is_null() {
        return Some(None);
    }
    let id = user["id"].as_str()?;
    if user["active"] != true
        || user["app"] != false
        || user["organization"]["id"] != workspace.to_string()
        || !Track::valid_identity("linear", id)
    {
        return None;
    }
    Some(Some(id.to_owned()))
}

pub(super) fn review(scope: &Scope, target: &str, body: &Value) -> Option<Observation> {
    let assignee = assignment(scope, target, body)??;
    let issue = body.pointer("/data/issue")?;
    let title = issue["title"].as_str()?;
    let stamp = issue["updatedAt"].as_str()?;
    chrono::DateTime::parse_from_rfc3339(stamp).ok()?;
    if title.trim().is_empty() {
        return None;
    }
    Some(Observation {
        issue_id: issue["id"].as_str()?.into(),
        assignee,
        version: sha256(&canonical_json(&json!([
            stamp,
            title,
            issue["state"]["id"],
            issue["state"]["type"]
        ]))),
    })
}

pub(crate) async fn status(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Scope>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(store.linear_scope(&who, id).await?))
}

pub(crate) async fn bind(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(expected): Json<Scope>,
) -> Result<Json<Scope>, ApiError> {
    let who = actor(&store, &headers).await?;
    let setup = store.prepare_linear_scope(&who, id, expected).await?;
    let (access, scope) = setup.read();
    let token = access.credential(key.0.as_deref())?.ok_or(Error::Denied)?;
    let client = Runtime::new(Duration::from_secs(15))
        .map_err(|_| ApiError::BadInput("Linear client unavailable."))?;
    let failure = || Error::Conflict("The Linear reader and team could not be verified.");
    let response = client
        .client
        .post(format!("{}/graphql", access.endpoint.trim_end_matches('/')))
        .bearer_auth(token.as_str())
        .header(header::CACHE_CONTROL, "no-cache")
        .json(&json!({"query":SETUP,"variables":{"id":scope.team_id}}))
        .send()
        .await
        .map_err(|_| failure())?;
    let retry = super::super::retry_seconds(response.headers());
    if !response.status().is_success() {
        let reason = super::super::tracker_error("linear", response, Some(token.as_str())).await;
        store.linear_scope_failed(setup, reason, retry).await?;
        return Err(failure().into());
    }
    if response.status() != reqwest::StatusCode::OK
        || response.headers().contains_key(header::CONTENT_RANGE)
    {
        return Err(failure().into());
    }
    let body = super::super::bounded_json(response, 16 * 1024, Some(token.as_str()))
        .await
        .ok_or_else(failure)?;
    if throttled(&body) {
        store
            .linear_scope_failed(setup, TrackerFailure::Throttled, retry)
            .await?;
        return Err(failure().into());
    }
    let data = data(&body).ok_or_else(failure)?;
    if !current(data, &data["team"], scope) {
        return Err(failure().into());
    }
    Ok(Json(store.save_linear_scope(&who, setup).await?))
}
