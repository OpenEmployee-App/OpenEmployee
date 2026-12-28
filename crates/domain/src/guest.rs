use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::sha256;

pub const PACKAGE_BYTES: usize = 32_768;
pub const GUEST_INPUT_BYTES: usize = 90_000;
pub const MAX_PACKAGES: usize = 8;

pub fn valid_module_name(name: &str) -> bool {
    name.len() <= 63
        && name.starts_with(|ch: char| ch.is_ascii_lowercase())
        && name
            .bytes()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'_')
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GuestModule {
    pub name: String,
    pub sha256: String,
    pub content: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GuestRequest {
    pub job: Uuid,
    pub task: Uuid,
    pub script: String,
    pub modules: Vec<GuestModule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Project>,
}

/// The controller supplies this immutable assignment. Model commands never select
/// a disk, a repository bundle, an executable path or a different task.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub id: Uuid,
    pub bundle_sha256: String,
    pub base_commit: String,
    pub branch: String,
    pub agent: CodingAgent,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CodingAgent {
    Native,
    Codex,
    ClaudeCode,
    Custom { adapter: String },
}

impl CodingAgent {
    pub fn adapter(&self) -> Option<&str> {
        match self {
            Self::Native => None,
            Self::Codex => Some("codex"),
            Self::ClaudeCode => Some("claude-code"),
            Self::Custom { adapter } => Some(adapter),
        }
    }
}

pub fn git_object(id: &str) -> bool {
    matches!(id.len(), 40 | 64)
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && id.bytes().any(|b| b != b'0')
}

pub fn branch_name(branch: &str) -> bool {
    branch.len() <= 160
        && branch != "HEAD"
        && !branch.contains("..")
        && branch
            .split('/')
            .all(|part| crate::valid_id(part) && !part.ends_with('.') && !part.ends_with(".lock"))
}

impl Project {
    pub fn valid(&self) -> bool {
        !self.id.is_nil()
            && self.bundle_sha256.len() == 64
            && git_object(&self.bundle_sha256)
            && git_object(&self.base_commit)
            && branch_name(&self.branch)
            && self.agent.adapter().is_none_or(crate::valid_id)
            && !matches!(&self.agent, CodingAgent::Custom{adapter} if matches!(adapter.as_str(),"native"|"codex"|"claude-code"))
    }
}

impl GuestRequest {
    pub fn valid(&self) -> bool {
        let mut names = BTreeSet::new();
        !self.script.trim().is_empty()
            && self
                .project
                .as_ref()
                .is_none_or(|p| p.valid() && self.modules.is_empty())
            && self.script.len() <= 16_000
            && !self.script.contains('\0')
            && self.modules.len() <= MAX_PACKAGES
            && self
                .modules
                .iter()
                .map(|file| file.content.len())
                .sum::<usize>()
                <= PACKAGE_BYTES
            && self.modules.iter().all(|file| {
                valid_module_name(&file.name)
                    && names.insert(&file.name)
                    && !file.content.is_empty()
                    && !file.content.contains('\0')
                    && sha256(file.content.as_bytes()) == file.sha256
            })
            && serde_json::to_vec(self).is_ok_and(|data| data.len() <= GUEST_INPUT_BYTES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engineering_bindings_require_immutable_sources_and_safe_names() {
        let mut project = Project {
            id: Uuid::new_v4(),
            bundle_sha256: "b".repeat(64),
            base_commit: "e".repeat(40),
            branch: "worker/feature-12".into(),
            agent: CodingAgent::Native,
        };
        assert!(project.valid());
        for candidate in [
            "-bad",
            "../main",
            "topic\nextra",
            "name.lock",
            "a//b",
            "a/../b",
            "one@{2}",
        ] {
            assert!(!branch_name(candidate));
        }
        for id in ["main", &"f".repeat(39), &"0".repeat(40)] {
            assert!(!git_object(id));
        }
        for name in ["../../bin/sh", "native", "codex", "claude-code", ""] {
            project.agent = CodingAgent::Custom {
                adapter: name.into(),
            };
            assert!(!project.valid());
        }
        project.agent = CodingAgent::Codex;
        assert!(project.valid());
        project.id = Uuid::nil();
        assert!(!project.valid());
    }

    #[test]
    fn guest_rejects_renamed_paths_tampering_collisions_and_oversized_messages() {
        let module = |name: &str, content: &str| GuestModule {
            name: name.into(),
            sha256: sha256(content.as_bytes()),
            content: content.into(),
        };
        let mut job = GuestRequest {
            job: Uuid::new_v4(),
            task: Uuid::new_v4(),
            script: "print(1)".into(),
            modules: vec![module("ledger", "value = 7")],
            project: None,
        };
        assert!(job.valid());
        job.modules[0].name = "../program".into();
        assert!(!job.valid());
        job.modules[0] = module("ledger", "value = 7");
        job.modules[0].content.push('0');
        assert!(!job.valid());
        job.modules = vec![module("ledger", "new"), module("ledger", "old")];
        assert!(!job.valid());
        job.modules = vec![
            module("ledger", &"x".repeat(PACKAGE_BYTES)),
            module("helper", "y"),
        ];
        assert!(!job.valid());
        job.modules = vec![module("ledger", &"\u{1}".repeat(PACKAGE_BYTES))];
        assert!(!job.valid());
    }
}
