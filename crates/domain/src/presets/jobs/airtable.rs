//! One approved risk transition on one existing Airtable task record.
use super::canonical_uid;
use crate::{Effect, Grant};
use chrono::DateTime;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub fn id(s: &str, prefix: &str) -> bool {
    s.len() == 17 && s.starts_with(prefix) && s.bytes().all(|c| c.is_ascii_alphanumeric())
}

pub fn scope(resource: &str) -> Option<(&str, &str, &str)> {
    let (base, rest) = resource.split_once('/')?;
    let (table, record) = rest.split_once('/')?;
    (id(base, "app") && id(table, "tbl") && id(record, "rec")).then_some((base, table, record))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Named {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transition {
    pub actor: String,
    pub table: String,
    pub title: Named,
    pub risk: Named,
    pub marker: Named,
    pub edited: Named,
    pub editor: Named,
    pub from: Named,
    pub to: Named,
}

pub fn label(s: &str) -> bool {
    !s.is_empty() && s.len() <= 256 && s.trim() == s && !s.chars().any(char::is_control)
}

impl Transition {
    pub fn parse(v: &Value) -> Option<Self> {
        let r: Self = serde_json::from_value(v.clone()).ok()?;
        let mut ids = BTreeSet::new();
        let mut labels = BTreeSet::new();
        if !id(&r.actor, "usr")
            || !label(&r.table)
            || r.columns().iter().any(|f| {
                !id(&f.id, "fld")
                    || !ids.insert(f.id.clone())
                    || !label(&f.name)
                    || !labels.insert(f.name.to_lowercase())
            })
            || [&r.from, &r.to]
                .iter()
                .any(|c| !id(&c.id, "sel") || !label(&c.name))
            || r.from.id == r.to.id
            || r.from.name.to_lowercase() == r.to.name.to_lowercase()
        {
            return None;
        }
        Some(r)
    }
    pub fn columns(&self) -> [&Named; 5] {
        [
            &self.title,
            &self.risk,
            &self.marker,
            &self.edited,
            &self.editor,
        ]
    }
    pub fn fields(&self, proof: &str) -> Value {
        json!({(self.risk.id.as_str()):self.to.name,(self.marker.id.as_str()):format!("oe-risk-{proof}")})
    }
}

pub fn valid_grant(grant: &Grant) -> bool {
    !grant.include_children
        && scope(&grant.resource).is_some()
        && (grant.capability == "project.task.read"
            || grant.capability == "project.risk.update" && grant.require_review)
        && grant
            .arguments
            .get("transition")
            .is_some_and(|v| matches!(v.as_slice(),[item] if Transition::parse(item).is_some()))
}

pub(super) fn valid_effect(effect: &Effect) -> bool {
    let args = &effect.arguments;
    let Some(transition) = args.get("transition").and_then(Transition::parse) else {
        return false;
    };
    let text = |name: &str| args.get(name).and_then(Value::as_str);
    scope(&effect.target.resource).is_some()
        && match effect.capability.as_str() {
            "project.task.read" => args.len() == 1,
            "project.risk.update" => {
                text("proof").is_some_and(|proof| {
                    canonical_uid(proof) && args.get("fields") == Some(&transition.fields(proof))
                }) && text("title").is_some_and(label)
                    && text("previous_actor").is_some_and(|s| id(s, "usr"))
                    && ["previous_time", "created_time"].iter().all(|name| {
                        text(name).is_some_and(|s| DateTime::parse_from_rfc3339(s).is_ok())
                    })
                    && text("schema_sha256")
                        .is_some_and(|s| s.len() == 64 && crate::guest::git_object(s))
            }
            _ => false,
        }
}
