//! Workflow and transition are one grant value. Two grants cannot be
//! combined to manufacture another workspace, property or option pair.
use super::canonical_uid;
use crate::{Effect, Grant};
use chrono::DateTime;
use serde::Deserialize;
use serde_json::{Value, json};

pub const VERSION: &str = "2026-12-01";

pub fn scope(resource: &str) -> Option<(&str, &str)> {
    let (source, page) = resource.split_once('/')?;
    (canonical_uid(source) && canonical_uid(page) && source != page).then_some((source, page))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub id: String,
    pub name: String,
    pub group_id: String,
    pub group_name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workflow {
    pub workspace_id: String,
    pub bot_id: String,
    pub database_id: String,
    pub property_id: String,
    pub property_name: String,
    pub from: Status,
    pub to: Status,
}

pub fn label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

// Property IDs come back already URL-encoded. They are opaque JSON map
// keys, never interpolated into a URL or decoded as a JSON pointer.
fn property_id(s: &str) -> bool {
    if s.is_empty() || s.len() > 128 || s == "title" {
        return false;
    }
    let mut chars = s.bytes();
    while let Some(c) = chars.next() {
        if c == b'%' {
            if !(0..2).all(|_| chars.next().is_some_and(|c| c.is_ascii_hexdigit())) {
                return false;
            }
        } else if !c.is_ascii_alphanumeric() && !b"._~-".contains(&c) {
            return false;
        }
    }
    true
}

impl Workflow {
    pub fn parse(value: &Value) -> Option<Self> {
        let w: Self = serde_json::from_value(value.clone()).ok()?;
        if !canonical_uid(&w.workspace_id)
            || !canonical_uid(&w.bot_id)
            || !canonical_uid(&w.database_id)
            || !property_id(&w.property_id)
            || !label(&w.property_name)
            || w.from.id == w.to.id
            || w.from.name == w.to.name
            || [&w.from, &w.to].iter().any(|s| {
                !canonical_uid(&s.id)
                    || !canonical_uid(&s.group_id)
                    || !label(&s.name)
                    || !label(&s.group_name)
            })
        {
            return None;
        }
        Some(w)
    }

    pub fn properties(&self) -> Value {
        json!({(self.property_id.as_str()):{"status":{"id":self.to.id}}})
    }
}

pub fn valid_grant(grant: &Grant) -> bool {
    !grant.include_children
        && scope(&grant.resource).is_some()
        && (grant.capability == "knowledge.page.read"
            || (grant.capability == "knowledge.page.review" && grant.require_review))
        && grant.arguments.get("workflow").is_some_and(
            |allowed| matches!(allowed.as_slice(),[value] if Workflow::parse(value).is_some()),
        )
}

pub(super) fn valid_effect(effect: &Effect) -> bool {
    let args = &effect.arguments;
    let Some(workflow) = args.get("workflow").and_then(Workflow::parse) else {
        return false;
    };
    scope(&effect.target.resource).is_some()
        && match effect.capability.as_str() {
            "knowledge.page.read" => args.len() == 1,
            "knowledge.page.review" => {
                args.get("properties") == Some(&workflow.properties())
                    && args
                        .get("page_title")
                        .and_then(Value::as_str)
                        .is_some_and(label)
                    && args
                        .get("previous_time")
                        .and_then(Value::as_str)
                        .is_some_and(|s| DateTime::parse_from_rfc3339(s).is_ok())
                    && args
                        .get("previous_editor")
                        .and_then(Value::as_str)
                        .is_some_and(canonical_uid)
                    && args
                        .get("schema_sha256")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.len() == 64 && crate::guest::git_object(s))
            }
            _ => false,
        }
}
