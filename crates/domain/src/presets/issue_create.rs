//! A human selects the repository and composes both published fields.
use super::{ArgType, Argument, Method, Operation, Verification, issue_comment, read};
use crate::{Effect, Error, Grant, Target, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

pub const CAPABILITY: &str = "tracker.issue.create";
pub const RESOURCE: &str = "issues";
const SCOPE: [&str; 2] = ["repository", "author_id"];

/// Portable roles contain only literal public text, never a connection,
/// credential or template expression evaluated against the assignment.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Rule {
    Selective {},
    AllTasks {
        public_title: String,
        public_body: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_routed: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_slack: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_teams: bool,
    },
    LinearChat(ChatDraft),
    JiraCloudChat(ChatDraft),
    JiraDataCenterChat(ChatDraft),
    LinearTasks(TaskDraft),
    JiraCloudTasks(TaskDraft),
    JiraDataCenterTasks(TaskDraft),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskDraft {
    pub public_title: String,
    pub public_body: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_routed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_slack: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_teams: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChatDraft {
    pub public_title: String,
    pub public_body: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_slack: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_teams: bool,
}

pub fn draft_mode(capability: &str) -> Option<&'static str> {
    match capability {
        CAPABILITY => Some("all_tasks"),
        super::linear_create::CAPABILITY => Some("linear_chat"),
        super::jira_create::CAPABILITY => Some("jira_cloud_chat"),
        super::jira_create::DC_CAPABILITY => Some("jira_data_center_chat"),
        _ => None,
    }
}

pub fn task_mode(capability: &str) -> Option<&'static str> {
    match capability {
        CAPABILITY => Some("all_tasks"),
        super::linear_create::CAPABILITY => Some("linear_tasks"),
        super::jira_create::CAPABILITY => Some("jira_cloud_tasks"),
        super::jira_create::DC_CAPABILITY => Some("jira_data_center_tasks"),
        _ => None,
    }
}

impl Default for Rule {
    fn default() -> Self {
        Self::Selective {}
    }
}

impl Rule {
    pub fn capability(&self) -> Option<&'static str> {
        match self {
            Self::Selective {} => None,
            Self::AllTasks { .. } => Some(CAPABILITY),
            Self::LinearChat(_) | Self::LinearTasks(_) => Some(super::linear_create::CAPABILITY),
            Self::JiraCloudChat(_) | Self::JiraCloudTasks(_) => {
                Some(super::jira_create::CAPABILITY)
            }
            Self::JiraDataCenterChat(_) | Self::JiraDataCenterTasks(_) => {
                Some(super::jira_create::DC_CAPABILITY)
            }
        }
    }

    pub fn selective(&self) -> bool {
        matches!(self, Self::Selective {})
    }

    pub fn validate(&self, capabilities: &[String]) -> Result<(), Error> {
        let (title, body) = match self {
            Self::Selective {} => return Ok(()),
            Self::AllTasks {
                public_title,
                public_body,
                ..
            } => (public_title, public_body),
            Self::LinearTasks(draft)
            | Self::JiraCloudTasks(draft)
            | Self::JiraDataCenterTasks(draft) => (&draft.public_title, &draft.public_body),
            Self::LinearChat(draft)
            | Self::JiraCloudChat(draft)
            | Self::JiraDataCenterChat(draft) => {
                if !draft.include_slack && !draft.include_teams {
                    return Err(Error::Invalid(
                        "choose Slack or Teams for chat issue drafts",
                    ));
                }
                (&draft.public_title, &draft.public_body)
            }
        };
        let capability = self.capability().expect("automatic publisher");
        if super::jira_create::provider(capability).is_some() && body.split('\n').count() > 64 {
            return Err(Error::Invalid(
                "Jira issue descriptions are limited to 64 lines",
            ));
        }
        if !capabilities.iter().any(|c| c == capability)
            || !valid_title(title)
            || !issue_comment::message(body)
        {
            return Err(Error::Invalid(
                "issue publication needs a create capability and explicit public text",
            ));
        }
        Ok(())
    }
}

fn valid_title(title: &str) -> bool {
    issue_comment::message(title) && !title.contains('\n') && title.len() <= 200
}

pub fn operation() -> Operation {
    let mut op = read(CAPABILITY, &[RESOURCE], 1);
    op.method = Method::Post;
    for key in SCOPE.into_iter().chain(["title", "body"]) {
        op.arguments.insert(
            key.into(),
            Argument {
                kind: ArgType::Text,
                required: true,
                allowed: vec![],
            },
        );
    }
    for key in ["title", "body"] {
        op.body.insert(key.into(), json!({"$arg":key}));
    }
    op.verification = Verification::Readback {
        path: op.path.clone(),
        pointer: "/repository".into(),
        argument: "repository".into(),
    };
    op
}

pub fn valid_grant(provider: &str, grant: &Grant) -> bool {
    provider == issue_comment::PROVIDER
        && grant.capability == CAPABILITY
        && grant.resource == RESOURCE
        && grant.require_review
        && !grant.include_children
        && grant.arguments.len() == SCOPE.len()
        && SCOPE.iter().all(|key| {
            matches!(grant.arguments.get(*key).map(Vec::as_slice), Some([v]) if issue_comment::scope(key, v))
        })
}

fn marker(proposal: Uuid) -> String {
    format!(
        "\n\n<!-- openemployee-issue:{} -->",
        sha256(proposal.as_bytes())
    )
}

pub fn proposal(
    id: Uuid,
    connection: Uuid,
    repository: String,
    author: String,
    title: String,
    mut body: String,
) -> Option<Effect> {
    body.push_str(&marker(id));
    let effect = Effect {
        capability: CAPABILITY.into(),
        target: Target {
            connection,
            resource: RESOURCE.into(),
        },
        arguments: [
            ("repository".into(), Value::String(repository)),
            ("author_id".into(), Value::String(author)),
            ("title".into(), Value::String(title)),
            ("body".into(), Value::String(body)),
        ]
        .into(),
    };
    valid(&effect, id).then_some(effect)
}

pub fn valid(effect: &Effect, id: Uuid) -> bool {
    effect.target.resource == RESOURCE
        && operation().validate_effect(effect).is_ok()
        && SCOPE
            .iter()
            .all(|key| issue_comment::scope(key, &effect.arguments[*key]))
        && effect.arguments["title"].as_str().is_some_and(valid_title)
        && effect.arguments["body"]
            .as_str()
            .and_then(|body| body.strip_suffix(&marker(id)))
            .is_some_and(issue_comment::message)
}

pub fn receipt(effect: &Effect, proposal: Uuid, number: &str, issue_id: &str) -> Option<Value> {
    if !valid(effect, proposal)
        || !issue_comment::identifier(number)
        || !issue_comment::identifier(issue_id)
    {
        return None;
    }
    let args = &effect.arguments;
    Some(json!({
        "operation":CAPABILITY, "repository":args["repository"], "number":number,
        "issue_id":issue_id, "author_id":args["author_id"],
        "title_sha256":sha256(args["title"].as_str()?.as_bytes()),
        "body_sha256":sha256(args["body"].as_str()?.as_bytes()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selective_roles_keep_their_pre_publication_digests() {
        let mut role: crate::RolePack =
            serde_json::from_str(include_str!("../../../../fixtures/roles/operations.json"))
                .unwrap();
        let original = "2514204ff8147d147df5fb20c5d3d9536dddd7d4364d29897a4c5f2877aea00e";
        assert_eq!(role.digest(), original);
        role.issue_publication = serde_json::from_value(json!({"mode":"selective"})).unwrap();
        assert_eq!(role.digest(), original);
        assert!(
            serde_json::to_value(&role)
                .unwrap()
                .get("issue_publication")
                .is_none()
        );
        role.issue_publication = serde_json::from_value(json!({"mode":"all_tasks",
            "public_title":"New review","public_body":"Check the shared queue."}))
        .unwrap();
        assert!(role.validate().is_err());
        role.capabilities.push(CAPABILITY.into());
        role.validate().unwrap();
        let version = role.digest();
        let mut rule = serde_json::to_value(&role.issue_publication).unwrap();
        assert!(rule.get("include_routed").is_none());
        rule["include_routed"] = json!(false);
        role.issue_publication = serde_json::from_value(rule.clone()).unwrap();
        assert_eq!(version, role.digest());
        rule["include_routed"] = json!(true);
        role.issue_publication = serde_json::from_value(rule.clone()).unwrap();
        assert_ne!(version, role.digest());
        assert_eq!(serde_json::to_value(&role.issue_publication).unwrap(), rule);
        let queued = role.digest();
        for key in ["include_slack", "include_teams"] {
            let mut chat = rule.clone();
            chat[key] = json!(false);
            role.issue_publication = serde_json::from_value(chat.clone()).unwrap();
            assert_eq!(role.digest(), queued);
            chat[key] = json!(true);
            role.issue_publication = serde_json::from_value(chat.clone()).unwrap();
            assert_ne!(role.digest(), queued);
            assert_eq!(serde_json::to_value(&role.issue_publication).unwrap(), chat);
            chat[key] = json!("false");
            assert!(serde_json::from_value::<Rule>(chat).is_err());
        }
        rule["include_routed"] = json!("false");
        assert!(serde_json::from_value::<Rule>(rule).is_err());
        role.issue_publication = Rule::default();
        assert_ne!(version, role.digest());
        for invalid in [
            json!({"mode":"all_tasks","public_title":"Missing body"}),
            json!({"mode":"selective","public_title":"Unexpected"}),
            json!({"mode":"selective","include_routed":true}),
            json!({"mode":"selective","include_slack":true}),
            json!({"mode":"selective","include_teams":true}),
            json!({"mode":"all_tasks","public_title":"Title","public_body":"Body","repository":"other/repo"}),
        ] {
            assert!(serde_json::from_value::<Rule>(invalid).is_err());
        }
    }

    #[test]
    fn selected_chat_drafts_require_a_channel_and_their_own_publisher() {
        let publishers = [
            super::super::linear_create::CAPABILITY,
            super::super::jira_create::CAPABILITY,
            super::super::jira_create::DC_CAPABILITY,
        ];
        for target in publishers {
            let mut rule = json!({"mode":draft_mode(target).unwrap(),"public_title":"New request","public_body":"See the shared queue."});
            let selected = [target.to_owned()];
            let parse = |value: &Value| serde_json::from_value::<Rule>(value.clone()).unwrap();
            assert!(parse(&rule).validate(&selected).is_err());
            for source in ["include_slack", "include_teams"] {
                let mut one = rule.clone();
                one[source] = json!(true);
                parse(&one).validate(&selected).unwrap();
                for other in publishers
                    .into_iter()
                    .chain([CAPABILITY])
                    .filter(|c| *c != target)
                {
                    assert!(parse(&one).validate(&[other.into()]).is_err());
                }
                assert_eq!(serde_json::to_value(parse(&one)).unwrap(), one);
            }
            rule["include_slack"] = json!(true);
            rule["include_teams"] = json!(true);
            parse(&rule).validate(&selected).unwrap();
            rule["public_body"] = json!("Line\n".repeat(64) + "Last");
            assert_eq!(
                parse(&rule).validate(&selected).is_err(),
                super::super::jira_create::provider(target).is_some()
            );
            rule["include_routed"] = json!(true);
            assert!(serde_json::from_value::<Rule>(rule).is_err());
        }
    }

    #[test]
    fn direct_and_queue_drafts_are_separate_from_old_chat_roles() {
        for target in [
            super::super::linear_create::CAPABILITY,
            super::super::jira_create::CAPABILITY,
            super::super::jira_create::DC_CAPABILITY,
        ] {
            let selected = [target.to_owned()];
            let mut spec = json!({"mode":task_mode(target).unwrap(),"public_title":"New request","public_body":"Check the queue."});
            let parse = |value: &Value| serde_json::from_value::<Rule>(value.clone()).unwrap();
            let direct = parse(&spec);
            direct.validate(&selected).unwrap();
            assert!(direct.validate(&[CAPABILITY.into()]).is_err());
            assert_eq!(serde_json::to_value(&direct).unwrap(), spec);
            spec["include_routed"] = json!(false);
            assert_eq!(parse(&spec), direct);
            spec["include_routed"] = json!(true);
            spec["include_teams"] = json!(true);
            let queue = parse(&spec);
            queue.validate(&selected).unwrap();
            assert_ne!(queue, direct);
            assert_eq!(serde_json::to_value(&queue).unwrap(), spec);
            spec["mode"] = json!(draft_mode(target).unwrap());
            assert!(serde_json::from_value::<Rule>(spec).is_err());
        }
    }

    #[test]
    fn one_exact_repository_and_identity_must_be_reviewed() {
        let mut grant = Grant {
            capability: CAPABILITY.into(),
            connection: Uuid::new_v4(),
            resource: RESOURCE.into(),
            require_review: true,
            include_children: false,
            expires_at: None,
            arguments: [
                ("repository".into(), vec![json!("example/desk")]),
                ("author_id".into(), vec![json!("29")]),
            ]
            .into(),
        };
        let check = |g: &Grant| valid_grant(issue_comment::PROVIDER, g);
        assert!(check(&grant));
        assert!(!valid_grant("other", &grant));
        grant.require_review = false;
        assert!(!check(&grant));
        grant.require_review = true;
        grant
            .arguments
            .get_mut("author_id")
            .unwrap()
            .push(json!("30"));
        assert!(!check(&grant));
        grant.arguments.remove("author_id");
        grant.arguments.insert("issue_id".into(), vec![json!("29")]);
        assert!(!check(&grant));
    }

    #[test]
    fn review_binds_both_fields_and_one_server_marker() {
        operation().validate().unwrap();
        let id = Uuid::new_v4();
        let make = |title: &str, body: &str| {
            proposal(
                id,
                Uuid::new_v4(),
                "example/desk".into(),
                "29".into(),
                title.into(),
                body.into(),
            )
        };
        let effect = make("Follow up", "Check this\ntomorrow").unwrap();
        assert!(valid(&effect, id));
        assert!(!valid(&effect, Uuid::new_v4()));
        assert!(make("Two\nlines", "Content").is_none());
        assert!(make("Title", "Content <!-- forged -->").is_none());
        assert!(make("Title", " ").is_none());
        assert!(receipt(&effect, id, "00", "12").is_none());
        let proof = receipt(&effect, id, "7", "123").unwrap();
        assert_eq!(proof["number"], "7");
        assert!(!proof.to_string().contains("Follow up"));
        assert!(!proof.to_string().contains("tomorrow"));
    }
}
