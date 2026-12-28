//! A comment is scoped to a single assigned issue, including its immutable ID.
use super::{
    ArgType, Argument, Method, Operation, Verification, issue_comment, linear_create::Destination,
    read,
};
use crate::{Effect, Grant, sha256};
use serde_json::{Value, json};
use uuid::Uuid;

pub const CAPABILITY: &str = "tracker.linear.issue.comment";
pub const PROVIDER: &str = "linear";
pub const CREATE: &str = "mutation OpenEmployeePublishComment($input: CommentCreateInput!) { commentCreate(input: $input) { success comment { id } } }";
const FIXED: [&str; 6] = [
    "workspace_id",
    "team_id",
    "team_key",
    "author_id",
    "issue_id",
    "assignee_id",
];

#[derive(Debug, PartialEq, Eq)]
pub struct Scope {
    pub destination: Destination,
    pub issue_id: Uuid,
    pub assignee_id: Uuid,
}

fn uuid(value: &Value) -> Option<Uuid> {
    let text = value.as_str()?;
    let id = Uuid::parse_str(text).ok()?;
    (!id.is_nil() && id.to_string() == text).then_some(id)
}

impl Scope {
    fn parse<'a>(key: &str, get: impl Fn(&str) -> Option<&'a Value>) -> Option<Self> {
        let destination = Destination::parse(
            get("team_id")?.as_str()?,
            get("workspace_id")?,
            get("author_id")?,
            get("team_key")?,
        )?;
        let issue_id = uuid(get("issue_id")?)?;
        let assignee_id = uuid(get("assignee_id")?)?;
        (destination.allows(key)
            && ![destination.workspace_id, destination.team_id].contains(&assignee_id)
            && ![
                destination.workspace_id,
                destination.team_id,
                destination.author_id,
                assignee_id,
            ]
            .contains(&issue_id))
        .then_some(Self {
            destination,
            issue_id,
            assignee_id,
        })
    }

    pub fn grant(grant: &Grant) -> Option<Self> {
        if grant.capability != CAPABILITY
            || !grant.require_review
            || grant.include_children
            || grant.arguments.len() != FIXED.len()
        {
            return None;
        }
        Self::parse(&grant.resource, |name| {
            let [one] = grant.arguments.get(name)?.as_slice() else {
                return None;
            };
            Some(one)
        })
    }

    pub fn reviewed(effect: &Effect) -> Option<Self> {
        operation().validate_effect(effect).ok()?;
        let args = &effect.arguments;
        let scope = Self::parse(&effect.target.resource, |name| args.get(name))?;
        let id = uuid(args.get("comment_id")?)?;
        let dst = &scope.destination;
        (id.get_version_num() == 4
            && ![
                dst.workspace_id,
                dst.team_id,
                dst.author_id,
                scope.assignee_id,
                scope.issue_id,
            ]
            .contains(&id)
            && issue_comment::message(args.get("body")?.as_str()?))
        .then_some(scope)
    }
}

pub fn prepare(effect: &mut Effect) -> bool {
    if effect.arguments.contains_key("comment_id") {
        return false;
    }
    effect
        .arguments
        .insert("comment_id".into(), json!(Uuid::new_v4()));
    Scope::reviewed(effect).is_some()
}

pub fn operation() -> Operation {
    let mut op = read(CAPABILITY, &["graphql"], 1);
    op.method = Method::Post;
    for key in FIXED.into_iter().chain(["body", "comment_id"]) {
        op.arguments.insert(
            key.into(),
            Argument {
                kind: ArgType::Text,
                required: true,
                allowed: vec![],
            },
        );
    }
    op.body.insert("query".into(), json!(CREATE));
    op.body.insert(
        "variables".into(),
        json!({"input":{
            "id":{"$arg":"comment_id"},"issueId":{"$arg":"issue_id"},"body":{"$arg":"body"}
        }}),
    );
    op.verification = Verification::Readback {
        path: op.path.clone(),
        pointer: "/issue_id".into(),
        argument: "issue_id".into(),
    };
    op
}

/// The executor supplies public text. Only the broker allocates a comment ID.
pub fn proposal_operation() -> Operation {
    let mut op = operation();
    op.arguments.remove("comment_id");
    op.body.get_mut("variables").unwrap()["input"]
        .as_object_mut()
        .unwrap()
        .remove("id");
    op
}

pub fn receipt(effect: &Effect, id: &str) -> Option<Value> {
    let scope = Scope::reviewed(effect)?;
    let args = &effect.arguments;
    (args["comment_id"]==id).then(||json!({
        "operation":CAPABILITY,"number":effect.target.resource,"issue_id":scope.issue_id,"comment_id":id,
        "workspace_id":scope.destination.workspace_id,"team_id":scope.destination.team_id,
        "author_id":scope.destination.author_id,"body_sha256":sha256(args["body"].as_str().unwrap().as_bytes())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Target, presets::Preset};

    #[test]
    fn one_reviewed_comment_has_a_broker_supplied_id_and_exact_destination() {
        for preset in [Preset::Linear, Preset::LinearIssuePublisher] {
            assert!(
                !preset
                    .operations()
                    .iter()
                    .any(|op| op.capability == CAPABILITY)
            );
        }
        let mut grant = Grant {
            capability: CAPABILITY.into(),
            resource: "OPS-7".into(),
            connection: Uuid::new_v4(),
            require_review: true,
            include_children: false,
            expires_at: None,
            arguments: FIXED
                .map(|key| {
                    (
                        key.into(),
                        vec![if key == "team_key" {
                            json!("OPS")
                        } else {
                            json!(Uuid::new_v4())
                        }],
                    )
                })
                .into(),
        };
        let scope = Scope::grant(&grant).unwrap();
        let mut effect = Effect {
            capability: CAPABILITY.into(),
            target: Target {
                connection: grant.connection,
                resource: grant.resource.clone(),
            },
            arguments: grant
                .arguments
                .iter()
                .map(|(k, v)| (k.clone(), v[0].clone()))
                .collect(),
        };
        effect
            .arguments
            .insert("body".into(), json!("Check the delivery."));
        proposal_operation().validate().unwrap();
        proposal_operation().validate_effect(&effect).unwrap();
        assert!(Scope::reviewed(&effect).is_none());
        assert!(prepare(&mut effect));
        assert!(!prepare(&mut effect));
        assert!(proposal_operation().validate_effect(&effect).is_err());
        operation().validate().unwrap();
        assert_eq!(Scope::reviewed(&effect).unwrap(), scope);
        let id = effect.arguments["comment_id"].as_str().unwrap();
        assert!(receipt(&effect, &Uuid::new_v4().to_string()).is_none());
        let proof = receipt(&effect, id).unwrap();
        assert_eq!(proof["issue_id"], json!(scope.issue_id));
        assert!(!proof.to_string().contains("delivery"));
        effect.target.resource = "OTHER-7".into();
        assert!(Scope::reviewed(&effect).is_none());
        grant.require_review = false;
        assert!(Scope::grant(&grant).is_none());
        grant.require_review = true;
        grant
            .arguments
            .get_mut("issue_id")
            .unwrap()
            .push(json!(Uuid::new_v4()));
        assert!(Scope::grant(&grant).is_none());
    }
}
