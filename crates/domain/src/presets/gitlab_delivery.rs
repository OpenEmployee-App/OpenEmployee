use crate::{Grant, presets::jobs::positive_id, valid_resource};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const PROVIDER: &str = "gitlab.delivery";

pub fn project(path: &str) -> Option<&str> {
    let id = path.strip_prefix("/api/v4/projects/")?;
    let id = id.strip_suffix('/').unwrap_or(id);
    positive_id(id).then_some(id)
}

pub fn valid_grant(grant: &Grant) -> bool {
    grant.capability == "development.change.read"
        && positive_id(&grant.resource)
        && !grant.include_children
        && grant.arguments.is_empty()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub project: String,
    pub reviewers: Vec<u64>,
    pub jobs: Vec<Job>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub name: String,
    pub runner_id: u64,
}

impl Policy {
    pub fn valid(&self, repository: &str, minimum: u16) -> bool {
        let mut names = BTreeSet::new();
        let mut people = BTreeSet::new();
        let id = |id| (1..=9_007_199_254_740_991u64).contains(&id);
        positive_id(&self.project)
            && valid_resource(repository)
            && repository.contains('/')
            && repository
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._/".contains(&b))
            && (1..=self.reviewers.len()).contains(&usize::from(minimum))
            && self.reviewers.len() <= 100
            && self.reviewers.iter().all(|&i| id(i) && people.insert(i))
            && (1..=32).contains(&self.jobs.len())
            && self.jobs.iter().all(|job| {
                id(job.runner_id)
                    && (1..=128).contains(&job.name.len())
                    && job.name.trim() == job.name
                    && !job.name.chars().any(char::is_control)
                    && names.insert(job.name.to_lowercase())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gitlab_delivery_uses_an_exact_numeric_project_and_distinct_reviewers() {
        for path in [
            "/api/v4/projects/0",
            "/api/v4/projects/0042",
            "/api/v4/projects/42/issues",
            "/api/v4/projects/foo%2Fbar",
            "/api/v4",
        ] {
            assert_eq!(project(path), None);
        }
        assert_eq!(project("/api/v4/projects/42/"), Some("42"));
        let mut p = Policy {
            project: "42".into(),
            reviewers: vec![10, 20],
            jobs: vec![Job {
                name: "test:linux".into(),
                runner_id: 3,
            }],
        };
        assert!(p.valid("company/team/repo", 2));
        assert!(!p.valid("company/team/repo", 0));
        assert!(!p.valid("company/team/repo", 3));
        assert!(!p.valid("company/../repo", 1));
        p.reviewers[1] = 10;
        assert!(!p.valid("company/team/repo", 1));
        p.reviewers.pop();
        p.jobs.push(Job {
            name: "Test:linux".into(),
            runner_id: 4,
        });
        assert!(!p.valid("company/team/repo", 1));
    }
}
