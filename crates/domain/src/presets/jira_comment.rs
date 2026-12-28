//! Issue keys can be reused. Post only to the reviewed, permanent issue ID.
use super::{
    ArgType, Argument, Method, Operation, Segment, Verification, issue_comment, jira_create, read,
};
use crate::{Effect, Grant, sha256};
use serde_json::{Value, json};
use uuid::Uuid;

pub const CAPABILITY: &str = "tracker.jira.cloud.issue.comment";
pub const PROPERTY: &str = "openemployee.comment";
pub const DC_CAPABILITY: &str = "tracker.jira.data_center.issue.comment";
pub const DC_MARKER: &str = "OpenEmployee reference: ";
pub use jira_create::{DC_PROVIDER, PROVIDER, Site};

pub fn provider(capability: &str) -> Option<&'static str> {
    match capability {
        CAPABILITY => Some(PROVIDER),
        DC_CAPABILITY => Some(DC_PROVIDER),
        _ => None,
    }
}

const FIXED: [&str; 5] = [
    "project_key",
    "project_id",
    "issue_id",
    "author_id",
    "assignee_id",
];

#[derive(Debug, PartialEq, Eq)]
pub struct Scope {
    pub site: Site,
    pub project_id: String,
    pub project_key: String,
    pub issue_id: String,
    pub author_id: String,
    pub assignee_id: String,
}

impl Scope {
    pub fn capability(&self) -> &'static str {
        match self.site {
            Site::Cloud { .. } => CAPABILITY,
            Site::DataCenter { .. } => DC_CAPABILITY,
        }
    }

    fn parse<'a>(
        capability: &str,
        key: &str,
        get: impl Fn(&str) -> Option<&'a Value>,
    ) -> Option<Self> {
        let project_id = get("project_id")?.as_str()?;
        let project_key = get("project_key")?.as_str()?;
        let issue_id = get("issue_id")?.as_str()?;
        let author_id = get("author_id")?.as_str()?;
        let assignee_id = get("assignee_id")?.as_str()?;
        let accounts = [author_id, assignee_id];
        let site = match capability {
            CAPABILITY if accounts.into_iter().all(jira_create::cloud_user) => {
                let text = get("cloud_id")?.as_str()?;
                let cloud_id = Uuid::parse_str(text).ok()?;
                if cloud_id.is_nil() || text != cloud_id.to_string() {
                    return None;
                }
                Site::Cloud { cloud_id }
            }
            DC_CAPABILITY if accounts.into_iter().all(jira_create::directory_user) => {
                jira_create::data_center_site(get("jira_dc_site")?.as_str()?)?
            }
            _ => return None,
        };
        let (prefix, number) = key.split_once('-')?;
        (prefix == project_key
            && jira_create::project_key(prefix)
            && [project_id, issue_id, number]
                .into_iter()
                .all(issue_comment::identifier))
        .then(|| Self {
            site,
            project_id: project_id.into(),
            project_key: project_key.into(),
            issue_id: issue_id.into(),
            author_id: author_id.into(),
            assignee_id: assignee_id.into(),
        })
    }

    pub fn grant(grant: &Grant) -> Option<Self> {
        if provider(&grant.capability).is_none()
            || !grant.require_review
            || grant.include_children
            || grant.arguments.len() != FIXED.len() + 1
        {
            return None;
        }
        Self::parse(&grant.capability, &grant.resource, |name| {
            let [one] = grant.arguments.get(name)?.as_slice() else {
                return None;
            };
            Some(one)
        })
    }

    pub fn reviewed(effect: &Effect) -> Option<Self> {
        contracted(&effect.capability)?
            .validate_effect(effect)
            .ok()?;
        let args = &effect.arguments;
        let reference = args["reference"].as_str()?;
        let id = Uuid::parse_str(reference).ok()?;
        if id.get_version_num() != 4 || id.to_string() != reference {
            return None;
        }
        let body = args["body"].as_str()?;
        if effect.capability == DC_CAPABILITY {
            let public = body.strip_suffix(&format!("\n\n{DC_MARKER}{reference}"))?;
            if !dc_text(public) {
                return None;
            }
        } else if args["document"] != jira_create::document(body)? {
            return None;
        }
        Self::parse(&effect.capability, &effect.target.resource, |name| {
            args.get(name)
        })
    }
}

fn dc_text(text: &str) -> bool {
    // A v2 wiki renderer can interpret mentions, macros and attachments.
    issue_comment::message(text)
        && text.lines().count() <= 64
        && !text.contains(DC_MARKER)
        && !text.contains(['[', ']', '{', '}', '!'])
}

pub fn prepare(effect: &mut Effect) -> bool {
    let Some(proposal) = proposal_operation(&effect.capability) else {
        return false;
    };
    if proposal.validate_effect(effect).is_err() {
        return false;
    }
    let Some(body) = effect.arguments.get("body").and_then(Value::as_str) else {
        return false;
    };
    let reference = Uuid::new_v4();
    if effect.capability == DC_CAPABILITY {
        if !dc_text(body) {
            return false;
        }
        let text = format!("{body}\n\n{DC_MARKER}{reference}");
        effect.arguments.insert("body".into(), json!(text));
    } else {
        let Some(doc) = jira_create::document(body) else {
            return false;
        };
        effect.arguments.insert("document".into(), doc);
    }
    effect
        .arguments
        .insert("reference".into(), json!(reference));
    Scope::reviewed(effect).is_some()
}

pub fn operation() -> Operation {
    contracted(CAPABILITY).expect("Cloud comment contract")
}

pub fn data_center_operation() -> Operation {
    contracted(DC_CAPABILITY).expect("Data Center comment contract")
}

pub fn contracted(capability: &str) -> Option<Operation> {
    let (version, site) = match capability {
        CAPABILITY => ("3", "cloud_id"),
        DC_CAPABILITY => ("2", "jira_dc_site"),
        _ => return None,
    };
    let mut op = read(capability, &["rest", "api", version, "issue"], 1);
    op.path.extend([
        Segment::Argument {
            name: "issue_id".into(),
        },
        Segment::Literal {
            text: "comment".into(),
        },
    ]);
    op.method = Method::Post;
    for key in FIXED
        .into_iter()
        .chain([site, "body", "reference"])
        .chain((capability == CAPABILITY).then_some("document"))
    {
        op.arguments.insert(
            key.into(),
            Argument {
                kind: if key == "document" {
                    ArgType::Object
                } else {
                    ArgType::Text
                },
                required: true,
                allowed: vec![],
            },
        );
    }
    if capability == CAPABILITY {
        op.body.insert("body".into(), json!({"$arg":"document"}));
        op.body.insert(
            "properties".into(),
            json!([{"key":PROPERTY,"value":{"reference":{"$arg":"reference"}}}]),
        );
    } else {
        op.body.insert("body".into(), json!({"$arg":"body"}));
    }
    // The collection can be checked even if the create response was lost.
    op.verification = Verification::Readback {
        path: op.path.clone(),
        pointer: "/reference".into(),
        argument: "reference".into(),
    };
    Some(op)
}

/// The model proposes text only. It cannot choose rich content or a recovery token.
pub fn proposal_operation(capability: &str) -> Option<Operation> {
    let mut op = contracted(capability)?;
    op.arguments.remove("document");
    op.arguments.remove("reference");
    op.body.remove("properties");
    op.body.insert("body".into(), json!({"$arg":"body"}));
    if let Verification::Readback {
        argument, pointer, ..
    } = &mut op.verification
    {
        *argument = "body".into();
        *pointer = "/body".into();
    }
    Some(op)
}

pub fn receipt(effect: &Effect, id: &str) -> Option<Value> {
    let scope = Scope::reviewed(effect)?;
    let args = &effect.arguments;
    if !issue_comment::identifier(id) {
        return None;
    }
    let (field, site) = scope.site.field();
    Some(json!({
        "operation": effect.capability, "number": effect.target.resource, "issue_id":scope.issue_id,
        "comment_id":id, (field):site, "project_id":scope.project_id,
        "author_id":scope.author_id, "reference":args["reference"],
        "body_sha256":sha256(args["body"].as_str()?.as_bytes())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Target, presets::Preset};

    fn binding() -> Grant {
        Grant {
            capability: CAPABILITY.into(),
            connection: Uuid::new_v4(),
            resource: "OPS-7".into(),
            include_children: false,
            require_review: true,
            expires_at: None,
            arguments: [
                ("cloud_id".into(), vec![json!(Uuid::new_v4())]),
                ("project_key".into(), vec![json!("OPS")]),
                ("project_id".into(), vec![json!("10003")]),
                ("author_id".into(), vec![json!("worker:50")]),
                ("assignee_id".into(), vec![json!("worker:60")]),
                ("issue_id".into(), vec![json!("671")]),
            ]
            .into(),
        }
    }

    #[test]
    fn cloud_comments_require_a_separate_exact_binding() {
        for preset in [
            Preset::JiraCloud,
            Preset::JiraDataCenter,
            Preset::JiraCloudIssuePublisher,
            Preset::JiraDataCenterIssuePublisher,
        ] {
            assert!(
                !preset
                    .operations()
                    .iter()
                    .any(|op| op.capability == CAPABILITY)
            );
        }
        let ops = Preset::JiraCloudIssueCommenter.operations();
        assert_eq!(ops, [Preset::JiraCloud.operations().remove(0), operation()]);
        for (key, bad) in [
            ("author_id", "jira-key:12"),
            ("assignee_id", "jira-key:15"),
            ("issue_id", "0671"),
            ("project_key", "IT"),
            ("project_id", "0"),
            ("cloud_id", "site"),
        ] {
            let mut grant = binding();
            grant.arguments.insert(key.into(), vec![json!(bad)]);
            assert!(Scope::grant(&grant).is_none());
        }
        let mut grant = binding();
        grant.require_review = false;
        assert!(Scope::grant(&grant).is_none());
        grant.require_review = true;
        grant
            .arguments
            .get_mut("assignee_id")
            .unwrap()
            .push(json!("worker:70"));
        assert!(Scope::grant(&grant).is_none());
    }

    #[test]
    fn data_center_requires_two_directory_keys_and_a_visible_exact_reference() {
        let mut grant = binding();
        grant.capability = DC_CAPABILITY.into();
        grant.arguments.remove("cloud_id");
        grant.arguments.insert(
            "jira_dc_site".into(),
            vec![json!("https://issues.example.org/jira")],
        );
        for key in ["author_id", "assignee_id"] {
            assert!(Scope::grant(&grant).is_none());
            grant
                .arguments
                .insert(key.into(), vec![json!(format!("jira-key:{key}"))]);
        }
        let scope = Scope::grant(&grant).unwrap();
        let op = data_center_operation();
        op.validate().unwrap();
        assert_eq!(op.body, [("body".into(), json!({"$arg":"body"}))].into());
        assert_eq!(
            Preset::JiraDataCenterIssueCommenter.operations(),
            [Preset::JiraDataCenter.operations().remove(0), op]
        );
        assert!(
            Preset::JiraCloudIssueCommenter
                .operations()
                .iter()
                .all(|op| op.capability != DC_CAPABILITY)
        );
        let mut effect = Effect {
            capability: grant.capability.clone(),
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
        for body in [
            "[~worker]",
            "{panel}",
            "!image!",
            "See OpenEmployee reference: 123",
        ] {
            effect.arguments.insert("body".into(), json!(body));
            assert!(!prepare(&mut effect));
        }
        effect
            .arguments
            .insert("body".into(), json!("Confirm delivery."));
        assert!(prepare(&mut effect));
        assert_eq!(Scope::reviewed(&effect), Some(scope));
        assert!(!effect.arguments.contains_key("document"));
        assert!(
            effect.arguments["body"]
                .as_str()
                .unwrap()
                .starts_with("Confirm delivery.\n\nOpenEmployee reference: ")
        );
        let proof = receipt(&effect, "10001").unwrap();
        assert!(proof.get("cloud_id").is_none());
        assert_eq!(proof["jira_dc_site"], effect.arguments["jira_dc_site"]);
        assert!(!proof.to_string().contains("Confirm"));
        effect
            .arguments
            .insert("reference".into(), json!(Uuid::new_v4()));
        assert!(Scope::reviewed(&effect).is_none());
    }

    #[test]
    fn broker_binds_the_exact_plain_document_and_opaque_reference_before_review() {
        let grant = binding();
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
            .insert("body".into(), json!("Confirm delivery.\n\nThank you."));
        proposal_operation(CAPABILITY).unwrap().validate().unwrap();
        operation().validate().unwrap();
        for key in ["document", "reference", "comment_id"] {
            let mut injected = effect.clone();
            injected.arguments.insert(key.into(), json!("chosen"));
            assert!(!prepare(&mut injected));
        }
        let mut other = effect.clone();
        assert!(prepare(&mut effect) && prepare(&mut other));
        assert_ne!(effect.arguments["reference"], other.arguments["reference"]);
        assert_eq!(
            Scope::reviewed(&effect).unwrap(),
            Scope::grant(&grant).unwrap()
        );
        assert!(grant.matches(&effect, chrono::Utc::now()));
        assert!(receipt(&effect, "01").is_none());
        let proof = receipt(&effect, "10001").unwrap();
        assert!(!proof.to_string().contains("Confirm"));
        assert_eq!(proof["reference"], effect.arguments["reference"]);
        effect.arguments.get_mut("document").unwrap()["content"][0]["content"][0]["type"] =
            json!("mention");
        assert!(Scope::reviewed(&effect).is_none());
    }
}
