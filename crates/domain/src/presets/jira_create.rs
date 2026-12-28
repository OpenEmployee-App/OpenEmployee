//! Jira publication. Cloud and Data Center never share site and user identities.
use super::{ArgType, Argument, Method, Operation, Verification, issue_comment, read};
use crate::{Effect, Grant, Target, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

pub const CAPABILITY: &str = "tracker.jira.cloud.issue.create";
pub const PROVIDER: &str = "jira.cloud";
pub const DC_CAPABILITY: &str = "tracker.jira.data_center.issue.create";
pub const DC_PROVIDER: &str = "jira.data_center";
const FIXED: [&str; 4] = ["project_key", "issue_type_id", "issue_type", "author_id"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Site {
    Cloud { cloud_id: Uuid },
    DataCenter { jira_dc_site: String },
}

impl Site {
    pub fn provider(&self) -> &'static str {
        match self {
            Self::Cloud { .. } => PROVIDER,
            Self::DataCenter { .. } => DC_PROVIDER,
        }
    }

    pub(super) fn field(&self) -> (&'static str, Value) {
        match self {
            Self::Cloud { cloud_id } => ("cloud_id", json!(cloud_id)),
            Self::DataCenter { jira_dc_site } => ("jira_dc_site", json!(jira_dc_site)),
        }
    }
}

pub fn provider(capability: &str) -> Option<&'static str> {
    match capability {
        CAPABILITY => Some(PROVIDER),
        DC_CAPABILITY => Some(DC_PROVIDER),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Destination {
    #[serde(flatten)]
    pub site: Site,
    pub project_id: String,
    pub project_key: String,
    pub issue_type_id: String,
    pub issue_type: String,
    pub author_id: String,
}

pub(super) fn cloud_user(account: &str) -> bool {
    !account.starts_with("jira-key:")
        && (1..=128).contains(&account.len())
        && account
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_:".contains(&c))
}

pub(super) fn project_key(key: &str) -> bool {
    (2..=10).contains(&key.len())
        && key.as_bytes()[0].is_ascii_uppercase()
        && key
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

pub(super) fn directory_user(account: &str) -> bool {
    account.strip_prefix("jira-key:").is_some_and(|key| {
        (1..=128).contains(&key.len())
            && !matches!(key, "." | "..")
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.@-".contains(&b))
    })
}

pub(super) fn data_center_site(base: &str) -> Option<Site> {
    // The store additionally requires the approved canonical endpoint.
    ((1..=2048).contains(&base.len())
        && !base.chars().any(char::is_whitespace)
        && !base.contains(['?', '#', '@'])
        && !base.ends_with('/'))
    .then(|| Site::DataCenter {
        jira_dc_site: base.into(),
    })
}

impl Destination {
    fn parse<'a>(
        capability: &str,
        project: &str,
        get: impl Fn(&str) -> Option<&'a Value>,
    ) -> Option<Self> {
        let key = get("project_key")?.as_str()?;
        let account = get("author_id")?.as_str()?;
        let site = match capability {
            CAPABILITY => {
                let cloud = get("cloud_id")?.as_str()?;
                let cloud_id = Uuid::parse_str(cloud).ok()?;
                if cloud_id.is_nil() || cloud_id.to_string() != cloud || !cloud_user(account) {
                    return None;
                }
                Site::Cloud { cloud_id }
            }
            DC_CAPABILITY if directory_user(account) => {
                data_center_site(get("jira_dc_site")?.as_str()?)?
            }
            _ => return None,
        };
        let kind = get("issue_type")?.as_str()?;
        let kind_id = get("issue_type_id")?.as_str()?;
        (issue_comment::identifier(project)
            && issue_comment::identifier(kind_id)
            && project_key(key)
            && kind.len() <= 100
            && !kind.contains('\n')
            && issue_comment::message(kind))
        .then(|| Self {
            site,
            project_id: project.into(),
            project_key: key.into(),
            author_id: account.into(),
            issue_type: kind.into(),
            issue_type_id: kind_id.into(),
        })
    }

    pub fn grant(g: &Grant) -> Option<Self> {
        if provider(&g.capability).is_none()
            || !g.require_review
            || g.include_children
            || g.arguments.len() != FIXED.len() + 1
        {
            return None;
        }
        Self::parse(&g.capability, &g.resource, |key| {
            let [value] = g.arguments.get(key)?.as_slice() else {
                return None;
            };
            Some(value)
        })
    }

    pub fn proposal(
        &self,
        proposal: Uuid,
        connection: Uuid,
        title: String,
        body: String,
    ) -> Option<Effect> {
        let (field, site) = self.site.field();
        let mut effect = Effect {
            capability: if matches!(self.site, Site::Cloud { .. }) {
                CAPABILITY
            } else {
                DC_CAPABILITY
            }
            .into(),
            target: Target {
                connection,
                resource: self.project_id.clone(),
            },
            arguments: [
                (field.into(), site),
                ("project_key".into(), json!(self.project_key)),
                ("issue_type_id".into(), json!(self.issue_type_id)),
                ("issue_type".into(), json!(self.issue_type)),
                ("author_id".into(), json!(self.author_id)),
                ("label".into(), json!(label(proposal))),
                ("title".into(), json!(title)),
                ("body".into(), json!(body)),
            ]
            .into(),
        };
        if matches!(self.site, Site::Cloud { .. }) {
            effect.arguments.insert("document".into(), document(&body)?);
        }
        (Self::reviewed(&effect).as_ref() == Some(self)).then_some(effect)
    }

    pub fn reviewed(effect: &Effect) -> Option<Self> {
        contracted(&effect.capability)?
            .validate_effect(effect)
            .ok()?;
        let args = &effect.arguments;
        let title = args["title"].as_str()?;
        let label = args["label"].as_str()?.strip_prefix("oe-pub-")?;
        if title.len() > 200
            || title.contains('\n')
            || !issue_comment::message(title)
            || !issue_comment::message(args["body"].as_str()?)
            || args["body"].as_str()?.split('\n').count() > 64
            || (effect.capability == CAPABILITY
                && args["document"] != document(args["body"].as_str()?)?)
            || label.len() != 32
            || !label
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        {
            return None;
        }
        Self::parse(&effect.capability, &effect.target.resource, |key| {
            args.get(key)
        })
    }

    pub fn allows(&self, key: &str) -> bool {
        key.split_once('-').is_some_and(|(project, number)| {
            project == self.project_key && issue_comment::identifier(number)
        })
    }
}

pub fn label(proposal: Uuid) -> String {
    format!("oe-pub-{}", &sha256(proposal.as_bytes())[..32])
}

pub(super) fn document(body: &str) -> Option<Value> {
    if !issue_comment::message(body) || body.split('\n').count() > 64 {
        return None;
    }
    let paragraphs: Vec<_> = body
        .split('\n')
        .map(|line| {
            let content = if line.is_empty() {
                vec![]
            } else {
                vec![json!({"type":"text","text":line})]
            };
            json!({"type":"paragraph","content":content})
        })
        .collect();
    Some(json!({"type":"doc","version":1,"content":paragraphs}))
}

pub fn operation() -> Operation {
    contracted(CAPABILITY).expect("built-in Jira Cloud operation")
}

pub fn contracted(capability: &str) -> Option<Operation> {
    let (version, site, description) = match capability {
        CAPABILITY => ("3", "cloud_id", "document"),
        DC_CAPABILITY => ("2", "jira_dc_site", "body"),
        _ => return None,
    };
    let mut op = read(capability, &["rest", "api", version, "issue"], 1);
    op.method = Method::Post;
    for key in FIXED
        .into_iter()
        .chain([site, "label", "title", "body"])
        .chain((capability == CAPABILITY).then_some("document"))
    {
        let kind = if key == "document" {
            ArgType::Object
        } else {
            ArgType::Text
        };
        op.arguments.insert(
            key.into(),
            Argument {
                kind,
                required: true,
                allowed: vec![],
            },
        );
    }
    op.body.insert(
        "fields".into(),
        json!({
            "project":{"id":{"$resource":true}},"issuetype":{"id":{"$arg":"issue_type_id"}},
            "summary":{"$arg":"title"},"description":{"$arg":description},"labels":[{"$arg":"label"}]
        }),
    );
    op.verification = Verification::Readback {
        path: op.path.clone(),
        pointer: "/label".into(),
        argument: "label".into(),
    };
    Some(op)
}

pub fn receipt(effect: &Effect, key: &str, id: &str) -> Option<Value> {
    let scope = Destination::reviewed(effect)?;
    if !scope.allows(key) || !issue_comment::identifier(id) {
        return None;
    }
    let args = &effect.arguments;
    let (site_field, site_value) = scope.site.field();
    Some(json!({
        "operation":effect.capability,"number":key,"issue_id":id,"label":args["label"],
        (site_field):site_value,"project_id":scope.project_id,"author_id":scope.author_id,
        "issue_type_id":scope.issue_type_id,"title_sha256":sha256(args["title"].as_str()?.as_bytes()),
        "body_sha256":sha256(args["body"].as_str()?.as_bytes())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::Preset;

    #[test]
    fn data_center_uses_a_site_key_and_v2_plain_description_only() {
        let op = Preset::JiraDataCenterIssuePublisher.operations().remove(0);
        op.validate().unwrap();
        assert_eq!(op.capability, DC_CAPABILITY);
        assert_eq!(op.body["fields"]["description"], json!({"$arg":"body"}));
        let mut grant = Grant {
            connection: Uuid::new_v4(),
            capability: DC_CAPABILITY.into(),
            resource: "10003".into(),
            include_children: false,
            require_review: true,
            expires_at: None,
            arguments: [
                (
                    "jira_dc_site".into(),
                    vec![json!("https://desk.example.org/jira")],
                ),
                ("author_id".into(), vec![json!("jira-key:JIRAUSER42")]),
                ("issue_type".into(), vec![json!("Task")]),
                ("project_key".into(), vec![json!("OPS")]),
                ("issue_type_id".into(), vec![json!("10001")]),
            ]
            .into(),
        };
        let scope = Destination::grant(&grant).unwrap();
        let effect = scope
            .proposal(
                Uuid::new_v4(),
                grant.connection,
                "Delivery".into(),
                "First line\nSecond line".into(),
            )
            .unwrap();
        assert!(grant.matches(&effect, chrono::Utc::now()));
        assert!(!effect.arguments.contains_key("document"));
        assert!(operation().validate_effect(&effect).is_err());
        let proof = receipt(&effect, "OPS-42", "101").unwrap();
        assert_eq!(proof["jira_dc_site"], "https://desk.example.org/jira");
        assert!(proof.get("cloud_id").is_none());
        assert_eq!(
            serde_json::from_value::<Destination>(serde_json::to_value(&scope).unwrap()).unwrap(),
            scope
        );
        grant.capability = CAPABILITY.into();
        assert!(Destination::grant(&grant).is_none());
        grant.capability = DC_CAPABILITY.into();
        for wrong in ["login", "worker:42", "jira-key:..", "jira-key:"] {
            grant
                .arguments
                .insert("author_id".into(), vec![json!(wrong)]);
            assert!(Destination::grant(&grant).is_none());
        }
    }

    #[test]
    fn only_cloud_can_publish_an_exact_plain_document_and_recovery_label() {
        for existing in [Preset::JiraCloud, Preset::JiraDataCenter] {
            assert!(
                !existing
                    .operations()
                    .iter()
                    .any(|op| op.capability == CAPABILITY)
            );
        }
        let op = operation();
        op.validate().unwrap();
        let mut grant = Grant {
            connection: Uuid::new_v4(),
            capability: CAPABILITY.into(),
            resource: "773".into(),
            include_children: false,
            require_review: true,
            expires_at: None,
            arguments: [
                ("cloud_id".into(), vec![json!(Uuid::new_v4())]),
                ("project_key".into(), vec![json!("OPS")]),
                ("author_id".into(), vec![json!("worker:42")]),
                ("issue_type".into(), vec![json!("Task")]),
                ("issue_type_id".into(), vec![json!("10001")]),
            ]
            .into(),
        };
        let scope = Destination::grant(&grant).unwrap();
        let proposal = Uuid::new_v4();
        let mut effect = scope
            .proposal(
                proposal,
                grant.connection,
                "Delivery".into(),
                "Check\n\nFollow up".into(),
            )
            .unwrap();
        assert!(grant.matches(&effect, chrono::Utc::now()));
        assert_eq!(effect.arguments["label"], label(proposal));
        assert_eq!(
            effect.arguments["document"]["content"][1],
            json!({"type":"paragraph","content":[]})
        );
        let proof = receipt(&effect, "OPS-7", "10042").unwrap();
        assert_eq!(proof["label"], label(proposal));
        assert!(!proof.to_string().contains("Follow up"));
        for (key, id) in [
            ("WRONG-7", "10042"),
            ("OPS-7", "10042x"),
            ("OPS-07", "10042"),
        ] {
            assert!(receipt(&effect, key, id).is_none());
        }
        effect.arguments.get_mut("document").unwrap()["content"][0]["content"][0]["type"] =
            json!("mention");
        assert!(Destination::reviewed(&effect).is_none());
        grant.require_review = false;
        assert!(Destination::grant(&grant).is_none());
        grant.require_review = true;
        grant
            .arguments
            .get_mut("issue_type_id")
            .unwrap()
            .push(json!("10002"));
        assert!(Destination::grant(&grant).is_none());
    }
}
