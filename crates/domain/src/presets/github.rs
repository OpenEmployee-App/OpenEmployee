//! GitHub.com delivery reads are independent of tracker and knowledge access.
use crate::{Grant, valid_id};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const PROVIDER: &str = "github.delivery";

pub fn pull_number(s: &str) -> Option<i32> {
    s.parse::<i32>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == s)
}

pub fn valid_grant(grant: &Grant) -> bool {
    grant.capability == "development.change.read"
        && pull_number(&grant.resource).is_some()
        && !grant.include_children
        && grant.arguments.is_empty()
}

pub fn repository(path: &str) -> Option<&str> {
    let repo = path.strip_prefix("/repos/")?;
    let repo = repo.strip_suffix('/').unwrap_or(repo);
    let (org, name) = repo.split_once('/')?;
    ((1..=39).contains(&org.len())
        && !org.starts_with('-')
        && !org.ends_with('-')
        && org.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        && (1..=100).contains(&name.len())
        && !matches!(name, "." | "..")
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)))
    .then_some(repo)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub workflow: String,
    pub checks: Vec<Check>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Check {
    Workflow { name: String, app_id: i32 },
    Status { name: String, creator_id: String },
}

impl Check {
    pub fn name(&self) -> &str {
        match self {
            Self::Workflow { name, .. } | Self::Status { name, .. } => name,
        }
    }
}

pub fn node_id(id: &str) -> bool {
    (1..=160).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_+/=-".contains(&c))
}

impl Policy {
    pub fn valid(&self) -> bool {
        let mut names = BTreeSet::new();
        self.workflow
            .strip_prefix(".github/workflows/")
            .is_some_and(|file| {
                valid_id(file) && (file.ends_with(".yml") || file.ends_with(".yaml"))
            })
            && (1..=32).contains(&self.checks.len())
            && self
                .checks
                .iter()
                .any(|c| matches!(c, Check::Workflow { .. }))
            && self.checks.iter().all(|c| {
                let name = c.name();
                (1..=128).contains(&name.len())
                    && name.trim() == name
                    && !name.chars().any(char::is_control)
                    && names.insert(name.to_lowercase())
                    && match c {
                        Check::Workflow { app_id, .. } => *app_id > 0,
                        Check::Status { creator_id, .. } => node_id(creator_id),
                    }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_delivery_pins_one_pull_and_unambiguous_producers() {
        for number in ["", "+3", "03", "0", "-1", "1/2", "2147483648"] {
            assert_eq!(pull_number(number), None);
        }
        assert_eq!(pull_number("17"), Some(17));
        assert_eq!(repository("/repos/Acme/red-team/"), Some("Acme/red-team"));
        for path in [
            "/Acme/a",
            "/repos/Acme/test/pulls",
            "/repos/Acme/a%2Fb",
            "/repos/Acme/..",
        ] {
            assert_eq!(repository(path), None);
        }
        let mut policy = Policy {
            workflow: ".github/workflows/check.yml".into(),
            checks: vec![Check::Status {
                name: "audit".into(),
                creator_id: "MDQ6User==".into(),
            }],
        };
        assert!(!policy.valid());
        policy.checks.push(Check::Workflow {
            name: "test / linux".into(),
            app_id: 12,
        });
        assert!(policy.valid());
        policy.checks.push(Check::Workflow {
            name: "Audit".into(),
            app_id: 12,
        });
        assert!(!policy.valid());
        policy.checks.pop();
        policy.workflow = ".github/workflows/../private.yaml".into();
        assert!(!policy.valid());
    }
}
