//! Jira Data Center REST v2. A login may be renamed or assigned to a new
//! person. Only the immutable directory key participates in routing.
use super::{Observation, Value, canonical_json, jira_version, sha256, tracker_identity};
use openemployee_store::{Track, issue_import::data_center::actor};

const PROVIDER: &str = "jira.data_center";

pub(in crate::execute) fn assignment(
    endpoint: &str,
    target: &str,
    item: &Value,
) -> Option<Option<String>> {
    let id = tracker_identity(PROVIDER, item)?;
    let base = endpoint.trim_end_matches('/');
    let project = target.split_once('-')?.0;
    let fields = item.get("fields")?;
    if item["self"] != format!("{base}/rest/api/2/issue/{id}")
        || item["key"] != target
        || fields["project"]["key"] != project
        || !Track::valid_identity(PROVIDER, fields["project"]["id"].as_str()?)
    {
        return None;
    }
    let user = fields.get("assignee")?;
    if user.is_null() {
        return Some(None);
    }
    let name = user["name"].as_str()?;
    if user["active"] != true
        || user.get("accountId").is_some()
        || user.get("accountType").is_some()
        || name.trim() != name
        || name.is_empty()
        || name.len() > 255
        || name.chars().any(char::is_control)
    {
        return None;
    }
    Some(Some(actor(user["key"].as_str()?)?))
}

pub(super) fn review(endpoint: &str, target: &str, item: &Value) -> Option<Observation> {
    let assignee = assignment(endpoint, target, item)??;
    let version = jira_version(PROVIDER, target, item)?;
    Some(Observation {
        issue_id: tracker_identity(PROVIDER, item)?,
        assignee,
        version: sha256(&canonical_json(&serde_json::json!([
            version,
            item["fields"]["assignee"]["name"]
        ]))),
    })
}
