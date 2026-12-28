use super::{Runtime, TrackerRead, tracker_assignee, tracker_identity};
use crate::api::{ApiError, CredentialKey, actor};
use axum::{Extension, Json, extract::State, http::HeaderMap};
use openemployee_domain::{canonical_json, presets::issue_comment, sha256};
use openemployee_store::{
    Error, Store,
    issue_import::{Observation, Outcome, Request, Start},
};
use serde_json::Value;
use std::time::Duration;

pub(super) mod data_center;
pub(crate) mod linear;

pub(crate) async fn choices(
    State(store): State<Store>,
    axum::extract::Path(seat): axum::extract::Path<uuid::Uuid>,
    headers: HeaderMap,
) -> Result<Json<Vec<openemployee_store::issue_import::Choice>>, ApiError> {
    let human = actor(&store, &headers).await?;
    Ok(Json(store.issue_import_choices(&human, seat).await?))
}

fn github_issue(target: &str, item: &Value) -> Option<Observation> {
    if item["state"] != "open"
        || item["title"].as_str()?.trim().is_empty()
        || item.get("pull_request").is_some()
    {
        return None;
    }
    match item.get("body")? {
        Value::Null => {}
        // Even if a publication is still awaiting readback, its opaque
        // marker cannot become an instruction to import another task.
        Value::String(body) if !body.contains("<!-- openemployee-issue:") => {}
        _ => return None,
    }
    let updated = item["updated_at"].as_str()?;
    chrono::DateTime::parse_from_rfc3339(updated).ok()?;
    let provider = issue_comment::PROVIDER;
    let issue_id = tracker_identity(provider, item)?;
    let assignee = tracker_assignee(provider, target, item)??;
    let actor_id = item["assignees"][0]["id"].as_u64().filter(|id| *id != 0)?;
    let version = sha256(&canonical_json(&serde_json::json!([
        updated,
        actor_id,
        item["title"],
        item["body"]
    ])));
    Some(Observation {
        issue_id,
        assignee,
        version,
    })
}

fn jira_version(provider: &str, target: &str, item: &Value) -> Option<String> {
    let fields = item.get("fields")?;
    let project = target.split_once('-')?.0;
    let project_id = fields.pointer("/project/id")?.as_str()?;
    let status = fields.pointer("/status/id")?.as_str()?;
    let category = fields.pointer("/status/statusCategory/key")?.as_str()?;
    let updated = fields["updated"].as_str()?;
    chrono::DateTime::parse_from_rfc3339(updated)
        .or_else(|_| chrono::DateTime::parse_from_str(updated, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .ok()?;
    if item["key"] != target
        || fields["project"]["key"] != project
        || !openemployee_store::Track::valid_identity(provider, project_id)
        || !openemployee_store::Track::valid_identity(provider, status)
        || fields["summary"].as_str()?.trim().is_empty()
        || !matches!(category, "new" | "indeterminate")
        || !fields.get("resolution")?.is_null()
    {
        return None;
    }
    let version = sha256(&canonical_json(&serde_json::json!([
        project_id,
        status,
        category,
        updated,
        fields["summary"]
    ])));
    Some(version)
}

fn jira_cloud_issue(target: &str, item: &Value) -> Option<Observation> {
    let provider = "jira.cloud";
    let account = item.pointer("/fields/assignee")?;
    if account["accountType"] != "atlassian" || account["active"] != true {
        return None;
    }
    Some(Observation {
        issue_id: tracker_identity(provider, item)?,
        assignee: tracker_assignee(provider, target, item)??,
        version: jira_version(provider, target, item)?,
    })
}

pub(crate) async fn submit(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    headers: HeaderMap,
    Json(request): Json<Request>,
) -> Result<Json<Outcome>, ApiError> {
    let human = actor(&store, &headers).await?;
    let check = match store.start_issue_import(&human, request).await? {
        Start::Imported(task_id) => return Ok(Json(Outcome::Imported { task_id })),
        Start::Read(check) => check,
    };
    let runtime = Runtime::new(Duration::from_secs(15))
        .map_err(|_| ApiError::BadInput("The tracker client could not start."))?;
    let (connection, effect) = check.read();
    let purpose = if check.linear_scope().is_some() {
        TrackerRead::LinearReview
    } else {
        TrackerRead::Import
    };
    let item = match runtime
        .tracker_read(connection, effect, key.0.as_deref(), purpose)
        .await
    {
        Ok(item) => item,
        Err((reason, retry)) => {
            store.issue_import_failed(*check, reason, retry).await?;
            return Err(Error::Conflict("The current tracker issue could not be verified.").into());
        }
    };
    let observed = match connection.provider.as_str() {
        "linear" => check
            .linear_scope()
            .and_then(|scope| linear::review(scope, &effect.target.resource, &item)),
        "jira.cloud" => jira_cloud_issue(&effect.target.resource, &item),
        "jira.data_center" => {
            data_center::review(&connection.endpoint, &effect.target.resource, &item)
        }
        issue_comment::PROVIDER => github_issue(&effect.target.resource, &item),
        _ => None,
    }
    .ok_or(Error::Conflict(
        "An open issue with one mapped assignee is required.",
    ))?;
    Ok(Json(
        store.finish_issue_import(&human, *check, observed).await?,
    ))
}
