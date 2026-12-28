//! Group membership is part of the grant, although ticket URLs omit it.
use super::{Runtime, api_request, checked_endpoint, readback_body};
use chrono::DateTime;
use openemployee_domain::{Effect, presets::jobs::FRESHDESK};
use serde_json::{Value, json};

fn scope(effect: &Effect) -> Option<(u64, u64)> {
    let (group, ticket) = effect.target.resource.split_once('/')?;
    Some((group.parse().ok()?, ticket.parse().ok()?))
}

fn agent_matches(body: &Value, group: u64, id: u64) -> bool {
    body["id"] == id
        && body["type"] == "support_agent"
        && body["contact"]["active"] == true
        && body["group_ids"]
            .as_array()
            .is_some_and(|groups| groups.iter().any(|g| g == group))
        && body.get("errors").is_none()
}

impl Runtime {
    pub(super) async fn check_responder(
        &self,
        endpoint: &str,
        effect: &Effect,
        token: &str,
    ) -> Option<()> {
        let (group, _) = scope(effect)?;
        let id = effect.arguments.get("responder_id")?.as_u64()?;
        let mut url = checked_endpoint(endpoint).ok()?;
        url.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .push("agents")
            .push(&id.to_string());
        let response = api_request(FRESHDESK, self.client.get(url), Some(token))
            .send()
            .await
            .ok()?;
        let data = readback_body(FRESHDESK, effect, response, Some(token)).await?;
        agent_matches(&data, group, id).then_some(())
    }
}

fn ticket(body: &Value, effect: &Effect) -> Option<DateTime<chrono::FixedOffset>> {
    let (group, id) = scope(effect)?;
    let assigned = body.get("responder_id")?;
    if body["id"] != id
        || body["group_id"] != group
        || body["spam"] != false
        || body.get("deleted").is_some_and(|v| v != false)
        || body.get("errors").is_some()
        || !(2..=5).contains(&body["status"].as_u64()?)
        || (!assigned.is_null() && assigned.as_u64().is_none_or(|id| id == 0))
    {
        return None;
    }
    DateTime::parse_from_rfc3339(body["updated_at"].as_str()?).ok()
}

pub(super) fn can_change(body: &Value, effect: &Effect) -> bool {
    if ticket(body, effect).is_none()
        || body["status"] != 2
        || body.get("updated_at") != effect.arguments.get("updated_at")
    {
        return false;
    }
    match effect.capability.as_str() {
        "support.case.assign" => body["responder_id"].is_null(),
        "support.case.pending" => body.get("responder_id") == effect.arguments.get("responder_id"),
        _ => false,
    }
}

pub(super) fn proof(body: &Value, effect: &Effect) -> Option<Value> {
    let after = ticket(body, effect)?;
    let mut evidence = json!({"id":body["id"],"group_id":body["group_id"],
        "responder_id":body["responder_id"],"status":body["status"],"updated_at":body["updated_at"]});
    if effect.capability == "support.case.read" {
        let subject = body["subject"].as_str()?;
        if !(1..=4).contains(&body["priority"].as_u64()?) {
            return None;
        }
        evidence["subject"] = json!(subject.chars().take(512).collect::<String>());
        evidence["priority"] = body["priority"].clone();
        for field in ["fr_due_by", "due_by"] {
            if let Some(v) = body.get(field).filter(|v| !v.is_null()) {
                DateTime::parse_from_rfc3339(v.as_str()?).ok()?;
                evidence[field] = v.clone();
            }
        }
        return Some(evidence);
    }
    let before =
        DateTime::parse_from_rfc3339(effect.arguments.get("updated_at")?.as_str()?).ok()?;
    if after <= before || body.get("responder_id") != effect.arguments.get("responder_id") {
        return None;
    }
    match effect.capability.as_str() {
        "support.case.assign" if body["status"] == 2 => Some(evidence),
        "support.case.pending" if body["status"] == 3 => Some(evidence),
        _ => None,
    }
}
