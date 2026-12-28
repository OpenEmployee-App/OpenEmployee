//! One explicitly reviewed publication to a named GitHub issue.
use super::{ArgType, Argument, Method, Operation, Verification, github, read};
use crate::{Effect, Grant, sha256};
use serde_json::{Value, json};
use uuid::Uuid;

pub const CAPABILITY: &str = "tracker.issue.comment";
pub const PROVIDER: &str = "github.issues";
const SCOPE: [&str; 3] = ["repository", "issue_id", "author_id"];
const PREFIX: &str = "\n\n<!-- openemployee-comment:";

pub fn operation() -> Operation {
    let mut op = read(CAPABILITY, &["issues", ":resource", "comments"], 1);
    op.method = Method::Post;
    for key in SCOPE.into_iter().chain(["body"]) {
        op.arguments.insert(
            key.into(),
            Argument {
                kind: ArgType::Text,
                required: true,
                allowed: vec![],
            },
        );
    }
    op.body.insert("body".into(), json!({"$arg":"body"}));
    op.verification = Verification::Readback {
        path: op.path.clone(),
        pointer: "/issue_id".into(),
        argument: "issue_id".into(),
    };
    op
}

pub(super) fn identifier(id: &str) -> bool {
    id.parse::<u64>()
        .is_ok_and(|v| v != 0 && id == v.to_string())
}

pub(super) fn scope(key: &str, value: &Value) -> bool {
    value.as_str().is_some_and(|value| match key {
        "repository" => github::repository(&format!("/repos/{value}")) == Some(value),
        "issue_id" | "author_id" => identifier(value),
        _ => false,
    })
}

pub fn valid_grant(provider: &str, grant: &Grant) -> bool {
    provider == PROVIDER
        && grant.capability == CAPABILITY
        && grant.require_review
        && !grant.include_children
        && github::pull_number(&grant.resource).is_some()
        && grant.arguments.len() == SCOPE.len()
        && grant
            .arguments
            .iter()
            .all(|(key, values)| matches!(values.as_slice(), [v] if scope(key, v)))
}

pub(super) fn message(text: &str) -> bool {
    !text.trim().is_empty()
        && text.len() <= 2048
        && text.trim() == text
        && !text.contains("<!--")
        && !text.contains("-->")
        && !text.chars().any(|ch| ch.is_control() && ch != '\n')
}

fn reference(proposal: Uuid) -> String {
    sha256(proposal.as_bytes())
}

/// Stamp the exact external text *before* digesting and showing the proposal.
pub fn prepare(effect: &mut Effect, proposal: Uuid) -> bool {
    if effect.capability != CAPABILITY {
        return false;
    }
    let Some(Value::String(body)) = effect.arguments.get_mut("body") else {
        return false;
    };
    if !message(body) {
        return false;
    }
    body.push_str(&format!("{PREFIX}{} -->", reference(proposal)));
    true
}

pub fn valid(effect: &Effect, proposal: Uuid) -> bool {
    effect.capability == CAPABILITY
        && github::pull_number(&effect.target.resource).is_some()
        && SCOPE
            .iter()
            .all(|key| effect.arguments.get(*key).is_some_and(|v| scope(key, v)))
        && effect
            .arguments
            .get("body")
            .and_then(Value::as_str)
            .and_then(|s| s.strip_suffix(&format!("{PREFIX}{} -->", reference(proposal))))
            .is_some_and(message)
}

pub fn receipt(effect: &Effect, proposal: Uuid, comment_id: &str) -> Option<Value> {
    (valid(effect, proposal) && identifier(comment_id)).then(|| {
        json!({
            "operation":CAPABILITY, "repository":effect.arguments["repository"],
            "number":effect.target.resource, "issue_id":effect.arguments["issue_id"],
            "author_id":effect.arguments["author_id"], "comment_id":comment_id,
            "body_sha256":sha256(effect.arguments["body"].as_str().unwrap().as_bytes()),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Target;

    #[test]
    fn issue_publication_needs_an_exact_review_and_a_broker_reference() {
        let mut grant = Grant {
            capability: CAPABILITY.into(),
            connection: Uuid::new_v4(),
            resource: "7".into(),
            include_children: false,
            require_review: true,
            expires_at: None,
            arguments: [
                ("repository".into(), vec![json!("example/desk")]),
                ("issue_id".into(), vec![json!("671")]),
                ("author_id".into(), vec![json!("29")]),
            ]
            .into(),
        };
        assert!(valid_grant(PROVIDER, &grant));
        assert!(!valid_grant("other", &grant));
        grant.require_review = false;
        assert!(!valid_grant(PROVIDER, &grant));
        grant.require_review = true;
        grant
            .arguments
            .get_mut("issue_id")
            .unwrap()
            .push(json!("672"));
        assert!(!valid_grant(PROVIDER, &grant));
        let mut effect = Effect {
            capability: CAPABILITY.into(),
            target: Target {
                connection: grant.connection,
                resource: "7".into(),
            },
            arguments: [
                ("body".into(), json!("Discuss the updated plan.")),
                ("issue_id".into(), json!("671")),
                ("author_id".into(), json!("29")),
                ("repository".into(), json!("example/desk")),
            ]
            .into(),
        };
        let proposal = Uuid::new_v4();
        assert!(!valid(&effect, proposal));
        assert!(prepare(&mut effect, proposal));
        operation().validate().unwrap();
        operation().validate_effect(&effect).unwrap();
        assert!(valid(&effect, proposal));
        assert!(!prepare(&mut effect, proposal));
        assert!(receipt(&effect, Uuid::new_v4(), "98").is_none());
        assert!(receipt(&effect, proposal, "01").is_none());
        let proof = receipt(&effect, proposal, "98").unwrap();
        assert_eq!(proof["issue_id"], "671");
        assert!(!proof.to_string().contains("updated plan"));
    }
}
