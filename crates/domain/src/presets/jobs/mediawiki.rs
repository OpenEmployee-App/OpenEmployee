//! One literal change to an existing plain-text page. The reviewed body is
//! also the base for preflight and for independently deriving the receipt.
use crate::{Effect, Grant, sha256, valid_id};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub const READ: &str = "knowledge.wiki.read";
pub const AMEND: &str = "knowledge.wiki.amend";

pub fn reserved(capability: &str) -> bool {
    matches!(capability, READ | AMEND)
}

pub fn page_id(resource: &str) -> Option<u32> {
    let id = resource.strip_prefix("0/")?;
    super::positive_id(id).then(|| id.parse().ok())?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workflow {
    pub wiki_id: String,
    pub actor_id: u32,
    pub actor_name: String,
    conditional_updates_verified: bool,
}

impl Workflow {
    pub fn parse(value: &Value) -> Option<Self> {
        let w: Self = serde_json::from_value(value.clone()).ok()?;
        (valid_id(&w.wiki_id)
            && w.actor_id > 0
            && label(&w.actor_name)
            && w.conditional_updates_verified)
            .then_some(w)
    }
}

pub fn valid_grant(grant: &Grant) -> bool {
    !grant.include_children
        && page_id(&grant.resource).is_some()
        && (grant.capability == READ || grant.capability == AMEND && grant.require_review)
        && matches!(grant.arguments.get("workflow").map(Vec::as_slice),
            Some([value]) if Workflow::parse(value).is_some())
}

pub fn text(s: &str) -> bool {
    !s.trim().is_empty()
        && s.len() <= 4096
        && !s.chars().any(|c| {
            (c.is_control() && c != '\n')
                || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

pub fn label(s: &str) -> bool {
    s.len() <= 255 && s.trim() == s && !s.contains('\n') && text(s)
}

pub fn revision(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?).ok().filter(|v| *v != 0)
}

pub fn amended(effect: &Effect) -> Option<String> {
    let args = &effect.arguments;
    let original = args.get("original")?.as_str()?;
    let before = args.get("before")?.as_str()?;
    let after = args.get("after")?.as_str()?;
    if args.len() != 6
        || !label(args.get("page_title")?.as_str()?)
        || revision(args.get("revision")?).is_none()
        || !text(original)
        || !text(before)
        || !text(after)
        || before.len() > 512
        || after.len() > 512
        || before == after
        // matches() would miss overlapping occurrences such as "aa" in "aaa".
        || original.find(before)? != original.rfind(before)?
    {
        return None;
    }
    let result = original.replacen(before, after, 1);
    text(&result).then_some(result)
}

pub(super) fn valid_effect(effect: &Effect) -> bool {
    page_id(&effect.target.resource).is_some()
        && effect
            .arguments
            .get("workflow")
            .and_then(Workflow::parse)
            .is_some()
        && match effect.capability.as_str() {
            READ => effect.arguments.len() == 1,
            AMEND => amended(effect).is_some(),
            _ => false,
        }
}

pub fn observation(effect: &Effect, title: &str, rev: u32, original: &str) -> Option<Value> {
    let page = page_id(&effect.target.resource)?;
    let w = Workflow::parse(effect.arguments.get("workflow")?)?;
    (label(title) && rev > 0 && text(original)).then(|| {
        json!({
            "wiki_id":w.wiki_id,"page_id":page,"page_title":title,"revision":rev,
            "original":original,"sha256":sha256(original.as_bytes())
        })
    })
}

pub fn receipt(effect: &Effect, attempt: Uuid, rev: u32) -> Option<Value> {
    let args = &effect.arguments;
    let previous = revision(args.get("revision")?)?;
    let page = page_id(&effect.target.resource)?;
    let w = Workflow::parse(args.get("workflow")?)?;
    let result = amended(effect)?;
    (effect.capability == AMEND && rev > previous).then(|| {
        json!({
            "wiki_id":w.wiki_id,"page_id":page,"page_title":args["page_title"],"revision":rev,
            "parent_id":previous,"sha256":sha256(result.as_bytes()),
            "actor_id":w.actor_id,"actor_name":w.actor_name,"applied_attempt":attempt
        })
    })
}

pub fn valid_receipt(effect: &Effect, attempt: Uuid, evidence: &Value) -> bool {
    let Some(rev) = revision(&evidence["revision"]) else {
        return false;
    };
    let expected = match effect.capability.as_str() {
        READ => evidence["page_title"]
            .as_str()
            .zip(evidence["original"].as_str())
            .and_then(|(title, original)| observation(effect, title, rev, original)),
        AMEND => receipt(effect, attempt, rev),
        _ => None,
    };
    expected.as_ref() == Some(evidence)
}
