//! A public ticket reply has a fixed actor and customer. The worker can
//! propose text but cannot choose the author or redirect the answer.
use super::{ZENDESK, zendesk_status_target};
use crate::{Effect, Grant, sha256};
use chrono::DateTime;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub const REPLY: &str = "support.case.reply";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Audience {
    pub agent_id: u64,
    pub requester_id: u64,
    public_audience_verified: bool,
}

// The reviewer must see the same numeric IDs in the browser.
pub fn id(n: u64) -> bool {
    (1..=9_007_199_254_740_991).contains(&n)
}

impl Audience {
    pub fn parse(value: &Value) -> Option<Self> {
        let w: Self = serde_json::from_value(value.clone()).ok()?;
        (w.public_audience_verified
            && id(w.agent_id)
            && id(w.requester_id)
            && w.agent_id != w.requester_id)
            .then_some(w)
    }
}

pub fn scope(resource: &str) -> Option<(u64, u64)> {
    zendesk_status_target(resource).filter(|&(org, ticket)| id(org) && id(ticket))
}

pub fn grant(provider: &str, grant: &Grant) -> bool {
    provider == ZENDESK
        && grant.capability == REPLY
        && grant.require_review
        && !grant.include_children
        && scope(&grant.resource).is_some()
        && matches!(grant.arguments.get("workflow").map(Vec::as_slice),
            Some([v]) if Audience::parse(v).is_some())
}

fn plain(body: &str) -> bool {
    // Zendesk substitutes placeholders and may render markup or mentions.
    !body.is_empty() && body.len() <= 2048 && body.trim() == body
        && !body.contains(['{', '}', '<', '>', '@', '[', ']', '*', '\u{60}'])
        && !body.contains("  ")
        && !body.chars().any(|c| c.is_control() ||
            matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
}

pub(super) fn valid(effect: &Effect) -> bool {
    let args = &effect.arguments;
    effect.capability == REPLY
        && scope(&effect.target.resource).is_some()
        && args.len() == 3
        && args.get("workflow").and_then(Audience::parse).is_some()
        && args.get("body").and_then(Value::as_str).is_some_and(plain)
        && args
            .get("updated_stamp")
            .and_then(Value::as_str)
            .is_some_and(|s| DateTime::parse_from_rfc3339(s).is_ok())
}

pub fn prior(effect: &Effect) -> Option<Value> {
    let (org, ticket) = scope(&effect.target.resource)?;
    valid(effect).then(|| {
        json!({"ticket":{"id":ticket, "organization_id":org,
        "status":"open","updated_at":effect.arguments["updated_stamp"]}})
    })
}

pub fn receipt(
    effect: &Effect,
    attempt: Uuid,
    audit_id: u64,
    comment_id: u64,
    updated_at: &str,
) -> Option<Value> {
    let args = &effect.arguments;
    let w = Audience::parse(args.get("workflow")?)?;
    let (org, ticket) = scope(&effect.target.resource)?;
    let before = DateTime::parse_from_rfc3339(args.get("updated_stamp")?.as_str()?).ok()?;
    let after = DateTime::parse_from_rfc3339(updated_at).ok()?;
    if !valid(effect) || attempt.is_nil() || !id(audit_id) || !id(comment_id) || after <= before {
        return None;
    }
    Some(
        json!({"ticket":{"id":ticket,"organization_id":org,"updated_at":updated_at},
        "agent_id":w.agent_id,"requester_id":w.requester_id,"public":true,
        "updated_stamp":args["updated_stamp"],
        "audit_id":audit_id,"comment_id":comment_id,
        "body_sha256":sha256(args.get("body")?.as_str()?.as_bytes()),
        "applied_attempt":attempt}),
    )
}

pub fn valid_receipt(effect: &Effect, attempt: Uuid, evidence: &Value) -> bool {
    let (Some(audit), Some(comment), Some(stamp)) = (
        evidence["audit_id"].as_u64(),
        evidence["comment_id"].as_u64(),
        evidence["ticket"]["updated_at"].as_str(),
    ) else {
        return false;
    };
    receipt(effect, attempt, audit, comment, stamp).as_ref() == Some(evidence)
}
