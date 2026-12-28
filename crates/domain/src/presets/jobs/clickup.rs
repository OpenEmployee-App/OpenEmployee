//! Apply the same bounds to new bindings and grants already on a seat.
use super::positive_id;
use crate::{Effect, Grant, valid_id};
use serde_json::Value;

pub fn scope(resource: &str) -> Option<(&str, &str, &str)> {
    let (workspace, rest) = resource.split_once('/')?;
    let (list, task) = rest.split_once('/')?;
    (positive_id(workspace)
        && positive_id(list)
        && (3..=32).contains(&task.len())
        && task.bytes().any(|c| c.is_ascii_digit())
        && task
            .bytes()
            .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase()))
    .then_some((workspace, list, task))
}

pub fn member(id: i64) -> bool {
    (1..=i64::from(i32::MAX)).contains(&id)
}

pub fn effort(ms: i64) -> bool {
    const QUARTER_HOUR: i64 = 15 * 60 * 1000;
    (QUARTER_HOUR..=32 * QUARTER_HOUR).contains(&ms) && ms % QUARTER_HOUR == 0
}

fn argument(name: &str, value: &Value) -> bool {
    match name {
        "assignee" => value.as_i64().is_some_and(member),
        "estimate_ms" => value.as_i64().is_some_and(effort),
        "previous_estimate_ms" => value == 0 || value.as_i64().is_some_and(effort),
        "updated_ms" => value
            .as_i64()
            .is_some_and(|ms| ms > 0 && chrono::DateTime::from_timestamp_millis(ms).is_some()),
        "status_id" => value.as_str().is_some_and(valid_id),
        _ => false,
    }
}

pub fn valid_grant(grant: &Grant) -> bool {
    !grant.include_children
        && scope(&grant.resource).is_some()
        && grant
            .arguments
            .iter()
            .all(|(name, values)| !values.is_empty() && values.iter().all(|v| argument(name, v)))
        && match grant.capability.as_str() {
            "project.task.read" => true,
            "project.task.assign" | "project.task.estimate" => {
                grant.require_review
                    && grant.arguments.contains_key("assignee")
                    && grant.arguments.contains_key("estimate_ms")
            }
            _ => false,
        }
}

pub(super) fn valid_effect(effect: &Effect) -> bool {
    scope(&effect.target.resource).is_some()
        && effect.arguments.iter().all(|(k, v)| argument(k, v))
        && (effect.capability != "project.task.estimate"
            || effect.arguments.get("previous_estimate_ms") != effect.arguments.get("estimate_ms"))
}
