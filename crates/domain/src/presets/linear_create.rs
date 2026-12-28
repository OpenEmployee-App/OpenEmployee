//! Only a reviewed issue can supply these fixed GraphQL variables.
use super::{ArgType, Argument, Method, Operation, Verification, issue_comment, read};
use crate::{Effect, Grant, Target, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

pub const CAPABILITY: &str = "tracker.linear.issue.create";
pub const PROVIDER: &str = "linear";
pub const CREATE: &str = "mutation OpenEmployeePublishIssue($input: IssueCreateInput!) { issueCreate(input: $input) { success issue { id identifier } } }";
const FIXED: [&str; 3] = ["workspace_id", "author_id", "team_key"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    pub workspace_id: Uuid,
    pub author_id: Uuid,
    pub team_id: Uuid,
    pub team_key: String,
}

fn uuid(text: &str) -> Option<Uuid> {
    let parsed = Uuid::parse_str(text).ok()?;
    (!parsed.is_nil() && parsed.to_string() == text).then_some(parsed)
}

impl Destination {
    pub(super) fn parse(
        team: &str,
        workspace: &Value,
        author: &Value,
        key: &Value,
    ) -> Option<Self> {
        let team_id = uuid(team)?;
        let workspace_id = uuid(workspace.as_str()?)?;
        let author_id = uuid(author.as_str()?)?;
        let team_key = key.as_str()?;
        (team_id != workspace_id
            && author_id != team_id
            && author_id != workspace_id
            && (2..=10).contains(&team_key.len())
            && team_key.as_bytes()[0].is_ascii_uppercase()
            && team_key
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()))
        .then(|| Self {
            workspace_id,
            author_id,
            team_id,
            team_key: team_key.to_owned(),
        })
    }

    pub fn grant(g: &Grant) -> Option<Self> {
        if g.capability != CAPABILITY
            || !g.require_review
            || g.include_children
            || g.arguments.len() != FIXED.len()
            || !FIXED
                .iter()
                .all(|k| g.arguments.get(*k).is_some_and(|v| v.len() == 1))
        {
            return None;
        }
        Self::parse(
            &g.resource,
            &g.arguments["workspace_id"][0],
            &g.arguments["author_id"][0],
            &g.arguments["team_key"][0],
        )
    }

    pub fn proposal(&self, connection: Uuid, title: String, body: String) -> Option<Effect> {
        let effect = Effect {
            capability: CAPABILITY.into(),
            target: Target {
                connection,
                resource: self.team_id.to_string(),
            },
            arguments: [
                ("workspace_id".into(), json!(self.workspace_id)),
                ("author_id".into(), json!(self.author_id)),
                ("team_key".into(), json!(self.team_key)),
                ("issue_id".into(), json!(Uuid::new_v4())),
                ("title".into(), json!(title)),
                ("body".into(), json!(body)),
            ]
            .into(),
        };
        (Self::reviewed(&effect).as_ref() == Some(self)).then_some(effect)
    }

    pub fn reviewed(effect: &Effect) -> Option<Self> {
        operation().validate_effect(effect).ok()?;
        let args = &effect.arguments;
        let title = args.get("title")?.as_str()?;
        let body = args.get("body")?.as_str()?;
        let issue = uuid(args.get("issue_id")?.as_str()?)?;
        let scope = Self::parse(
            &effect.target.resource,
            args.get("workspace_id")?,
            args.get("author_id")?,
            args.get("team_key")?,
        )?;
        (effect.capability == CAPABILITY
            && issue.get_version_num() == 4
            && ![scope.workspace_id, scope.team_id, scope.author_id].contains(&issue)
            && !title.contains('\n')
            && title.len() <= 200
            && issue_comment::message(title)
            && issue_comment::message(body))
        .then_some(scope)
    }

    pub fn allows(&self, identifier: &str) -> bool {
        identifier.split_once('-').is_some_and(|(prefix, number)| {
            prefix == self.team_key
                && number
                    .parse::<u64>()
                    .is_ok_and(|n| n > 0 && n.to_string() == number)
        })
    }
}

pub fn operation() -> Operation {
    let mut op = read(CAPABILITY, &["graphql"], 1);
    op.method = Method::Post;
    for key in FIXED.into_iter().chain(["issue_id", "title", "body"]) {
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
            "id":{"$arg":"issue_id"},"teamId":{"$resource":true},
            "title":{"$arg":"title"},"description":{"$arg":"body"}
        }}),
    );
    op.verification = Verification::Readback {
        path: op.path.clone(),
        // The broker checks the normalized receipt after an independent query.
        pointer: "/issue_id".into(),
        argument: "issue_id".into(),
    };
    op
}

pub fn receipt(effect: &Effect, identifier: &str, issue_id: &str) -> Option<Value> {
    let scope = Destination::reviewed(effect)?;
    let args = &effect.arguments;
    if args["issue_id"] != issue_id || !scope.allows(identifier) {
        return None;
    }
    Some(json!({
        "operation":CAPABILITY,"issue_id":issue_id,"number":identifier,"workspace_id":scope.workspace_id,
        "team_id":scope.team_id,"author_id":scope.author_id,
        "title_sha256":sha256(args["title"].as_str()?.as_bytes()),
        "body_sha256":sha256(args["body"].as_str()?.as_bytes()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EffectKind, presets::Preset};

    #[test]
    fn publication_is_separate_from_the_existing_reader_and_pins_every_scope() {
        let original = Preset::Linear.operations();
        assert!(original.iter().all(|op| op.capability != CAPABILITY));
        let ops = Preset::LinearIssuePublisher.operations();
        assert_eq!(ops[0], original[0]);
        ops[1].validate().unwrap();
        assert_eq!(ops[1].effect_kind(), EffectKind::Write);
        let mut grant = Grant {
            capability: CAPABILITY.into(),
            connection: Uuid::new_v4(),
            resource: Uuid::new_v4().to_string(),
            include_children: false,
            require_review: true,
            expires_at: None,
            arguments: [
                ("workspace_id".into(), vec![json!(Uuid::new_v4())]),
                ("author_id".into(), vec![json!(Uuid::new_v4())]),
                ("team_key".into(), vec![json!("OPS")]),
            ]
            .into(),
        };
        let scope = Destination::grant(&grant).unwrap();
        let effect = scope
            .proposal(
                grant.connection,
                "Review the statement".into(),
                "Check totals.".into(),
            )
            .unwrap();
        assert!(grant.matches(&effect, chrono::Utc::now()));
        let id = effect.arguments["issue_id"].as_str().unwrap();
        let proof = receipt(&effect, "OPS-23", id).unwrap();
        let Verification::Readback {
            pointer, argument, ..
        } = &ops[1].verification
        else {
            panic!("expected readback");
        };
        assert_eq!(proof.pointer(pointer), effect.arguments.get(argument));
        assert!(!proof.to_string().contains("statement"));
        for wrong in ["OTHER-23", "OPS-023", "OPS-0", "OPS-+1", "OPS-1-2"] {
            assert!(receipt(&effect, wrong, id).is_none());
        }
        assert!(receipt(&effect, "OPS-23", &Uuid::new_v4().to_string()).is_none());
        assert!(
            scope
                .proposal(grant.connection, "a\nb".into(), "text".into())
                .is_none()
        );
        grant.require_review = false;
        assert!(Destination::grant(&grant).is_none());
        grant.require_review = true;
        grant
            .arguments
            .get_mut("author_id")
            .unwrap()
            .push(json!(Uuid::new_v4()));
        assert!(Destination::grant(&grant).is_none());
    }
}
