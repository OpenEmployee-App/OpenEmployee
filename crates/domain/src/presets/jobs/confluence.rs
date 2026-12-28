//! Only a pre-existing, company-selected property can change. Approvals
//! include the current property and its full, bounded replacement.
use super::positive_id;
use crate::{Effect, Grant, valid_id};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

pub const KEY: &str = "openemployee.page-review.v1";
pub const RESTORE: &str = "knowledge.page.review.restore";
pub const REVIEW: &str = "knowledge.page.review";
pub const READ: &str = "knowledge.page.read";

pub fn page_query() -> BTreeMap<String, String> {
    [
        ("status", "current"),
        ("body-format", "storage"),
        ("include-properties", "true"),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .into()
}

pub fn id(s: &str) -> bool {
    positive_id(s) && s.parse::<i64>().is_ok()
}

pub fn scope(resource: &str) -> Option<(&str, &str)> {
    let (space, page) = resource.split_once('/')?;
    (id(space) && id(page)).then_some((space, page))
}

pub fn title(s: &str) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= 1024 && !s.chars().any(char::is_control)
}

pub fn version(v: &Value) -> Option<i64> {
    v.as_i64().filter(|n| (1..=i64::from(i32::MAX)).contains(n))
}

pub fn valid_review(v: &Value, initial: bool) -> bool {
    let Some(fields) = v.as_object() else {
        return false;
    };
    if initial && fields.len() == 1 && v["result"] == "unreviewed" {
        return true;
    }
    fields.len() == 4
        && matches!(v["result"].as_str(), Some("aligned" | "needs_revision"))
        && version(&v["page_version"]).is_some()
        && v["storage_sha256"].as_str().is_some_and(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        && v["reference"]
            .as_str()
            .is_some_and(|s| valid_id(s) && s.strip_prefix("REV-").is_some_and(valid_id))
}

pub fn valid_grant(grant: &Grant) -> bool {
    !grant.include_children
        && scope(&grant.resource).is_some()
        && match grant.capability.as_str() {
            "knowledge.page.read" => true,
            REVIEW | RESTORE => grant.require_review
                && grant.arguments.get("property_id").is_some_and(
                    |values| matches!(values.as_slice(),[value] if value.as_str().is_some_and(id)),
                ),
            _ => false,
        }
}

pub(super) fn valid_effect(effect: &Effect) -> bool {
    let args = &effect.arguments;
    if scope(&effect.target.resource).is_none() {
        return false;
    }
    match effect.capability.as_str() {
        "knowledge.page.read" => args.is_empty(),
        REVIEW | RESTORE => {
            let restoring = effect.capability == RESTORE;
            args.get("property_id")
                .and_then(Value::as_str)
                .is_some_and(id)
                && args
                    .get("page_title")
                    .and_then(Value::as_str)
                    .is_some_and(title)
                && args
                    .get("previous_version")
                    .and_then(version)
                    .is_some_and(|n| args.get("new_version").and_then(version) == Some(n + 1))
                && args
                    .get("previous_review")
                    .is_some_and(|v| valid_review(v, !restoring))
                && args
                    .get("review")
                    .is_some_and(|v| valid_review(v, restoring))
                && args.get("previous_review") != args.get("review")
                && (!restoring
                    || (args
                        .get("original_attempt")
                        .and_then(Value::as_str)
                        .is_some_and(|s| {
                            super::canonical_uid(s)
                                && args.get("version_message") == Some(&json!(message(s)))
                        })
                        && compatible(&args["previous_review"], &args["review"])))
        }
        _ => false,
    }
}

fn compatible(current: &Value, prior: &Value) -> bool {
    prior["result"] == "unreviewed"
        || (prior["page_version"] == current["page_version"]
            && prior["storage_sha256"] == current["storage_sha256"])
}

fn message(attempt: &str) -> String {
    format!(
        "OpenEmployee correction {}",
        crate::sha256(attempt.as_bytes())
    )
}

/// This value is compared with the independently observed marker, not
/// derived from a client-provided patch or an untrusted page body.
pub fn receipt(effect: &Effect, acknowledged: bool) -> Option<Value> {
    let (space, page) = scope(&effect.target.resource)?;
    if !matches!(effect.capability.as_str(), REVIEW | RESTORE) || !valid_effect(effect) {
        return None;
    }
    let args = &effect.arguments;
    let mut proof = json!({"space_id":space, "page_id":page,
        "property_id":args["property_id"],"property_version":args["new_version"],"review":args["review"]});
    if effect.capability == RESTORE {
        proof["restores_attempt"] = args["original_attempt"].clone();
        proof["version_message"] = args["version_message"].clone();
    } else if acknowledged {
        proof["confirmed_change"] = json!({"page_title":args["page_title"],
            "from":args["previous_review"],"from_version":args["previous_version"]});
    }
    Some(proof)
}

/// Only the broker constructs this inverse, from its exact forward
/// proposal and the receipt of a confirmed versioned property update.
pub fn inverse(attempt: Uuid, original: &Effect, evidence: &Value) -> Option<Effect> {
    if original.capability != REVIEW || receipt(original, true)?.ne(evidence) {
        return None;
    }
    let mut effect = original.clone();
    effect.capability = RESTORE.into();
    let args = &mut effect.arguments;
    let after = version(&args["new_version"])?;
    args.insert("previous_version".into(), json!(after));
    args.insert("new_version".into(), json!(after + 1));
    args.insert(
        "previous_review".into(),
        original.arguments["review"].clone(),
    );
    args.insert(
        "review".into(),
        original.arguments["previous_review"].clone(),
    );
    args.insert("original_attempt".into(), json!(attempt));
    args.insert(
        "version_message".into(),
        json!(message(&attempt.to_string())),
    );
    valid_effect(&effect).then_some(effect)
}
