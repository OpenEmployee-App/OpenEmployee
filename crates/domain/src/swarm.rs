//! Durable, bounded coordination plans for teams of AI employees.

use crate::{canonical_json, sha256, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SwarmTopology {
    Sequential,
    Parallel,
    Dag,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum SwarmRisk {
    Read,
    Draft,
    Write,
    Consequential,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SwarmNodeKind {
    Worker,
    Specialist,
    Evaluator,
    Approval,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SwarmStatus {
    Draft,
    Queued,
    Running,
    Paused,
    Canceling,
    Completed,
    Failed,
    Canceled,
}

impl SwarmStatus {
    pub fn can_transition(self, next: Self) -> bool {
        use SwarmStatus::*;
        matches!(
            (self, next),
            (Draft, Queued)
                | (Queued, Running)
                | (Queued, Canceled)
                | (Running, Paused)
                | (Running, Canceling)
                | (Running, Canceled)
                | (Running, Completed)
                | (Running, Failed)
                | (Paused, Running)
                | (Paused, Canceling)
                | (Paused, Canceled)
                | (Canceling, Canceled)
                | (Canceling, Failed)
                | (Draft, Draft)
                | (Queued, Queued)
                | (Running, Running)
                | (Paused, Paused)
                | (Canceling, Canceling)
        )
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SwarmMessageKind {
    Request,
    Result,
    Evidence,
    Question,
    Escalation,
    ApprovalRequest,
    Failure,
    Uncertainty,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SwarmEventKind {
    Created,
    Queued,
    Started,
    ChildStarted,
    ChildFinished,
    ToolRequested,
    ApprovalGranted,
    ApprovalDenied,
    EvidenceRecorded,
    Paused,
    Resumed,
    RetryScheduled,
    UncertainEffect,
    Reconciled,
    Canceled,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SwarmBudget {
    pub wall_clock_seconds: u32,
    pub max_children: u16,
    pub max_parallel: u16,
    pub max_depth: u8,
    pub max_retries: u8,
    pub max_tool_calls: u32,
    pub max_messages: u32,
    pub provider_budget_micros: u64,
    pub storage_bytes: u64,
    /// Omit absent extensions so existing signed plan digests remain stable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_workspaces: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_browser_sessions: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_code_sessions: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_workspace_seconds: Option<u32>,
}

impl Default for SwarmBudget {
    fn default() -> Self {
        Self {
            wall_clock_seconds: 7_200,
            max_children: 32,
            max_parallel: 8,
            max_depth: 1,
            max_retries: 2,
            max_tool_calls: 512,
            max_messages: 1_024,
            provider_budget_micros: 50_000_000,
            storage_bytes: 512 * 1024 * 1024,
            max_tokens: None,
            max_workspaces: None,
            max_browser_sessions: None,
            max_code_sessions: None,
            max_workspace_seconds: None,
        }
    }
}

impl SwarmBudget {
    pub fn token_ceiling(&self) -> u64 {
        self.max_tokens.unwrap_or(1_000_000)
    }

    pub fn workspace_seconds(&self) -> u32 {
        self.max_workspace_seconds.unwrap_or(
            self.wall_clock_seconds
                .saturating_mul(self.max_parallel.into()),
        )
    }

    pub fn validate(&self) -> bool {
        (1..=86_400).contains(&self.wall_clock_seconds)
            && (1..=256).contains(&self.max_children)
            && (1..=64).contains(&self.max_parallel)
            && self.max_depth <= 8
            && self.max_retries <= 5
            && (1..=65_536).contains(&self.max_tool_calls)
            && (1..=1_000_000).contains(&self.max_messages)
            && (1..=1_000_000_000_000).contains(&self.provider_budget_micros)
            && (1..=64 * 1024 * 1024 * 1024).contains(&self.storage_bytes)
            && (1..=1_000_000_000).contains(&self.token_ceiling())
            && [
                self.max_workspaces,
                self.max_browser_sessions,
                self.max_code_sessions,
            ]
            .into_iter()
            .flatten()
            .all(|n| n <= 64)
            && self.workspace_seconds() <= 86_400 * 64
    }

    pub fn permits_reservation(
        &self,
        provider_micros: u64,
        tool_calls: u32,
        messages: u32,
        storage_bytes: u64,
    ) -> bool {
        provider_micros <= self.provider_budget_micros
            && tool_calls <= self.max_tool_calls
            && messages <= self.max_messages
            && storage_bytes <= self.storage_bytes
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SwarmNode {
    pub id: String,
    pub title: String,
    pub kind: SwarmNodeKind,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub seat_id: Option<Uuid>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Explicit per-node targets further restrict existing grants. An omitted
    /// list retains v1's seat intersection and the original plan digest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<crate::Target>,
    #[serde(default)]
    pub required_evidence: Vec<String>,
    pub risk: SwarmRisk,
    #[serde(default = "default_attempts")]
    pub max_attempts: u8,
    #[serde(default)]
    pub allow_spawn: bool,
}

fn default_attempts() -> u8 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SwarmPolicy {
    #[serde(default)]
    pub require_review_for_writes: bool,
    #[serde(default)]
    pub require_review_for_consequential: bool,
    #[serde(default)]
    pub allowed_models: Vec<String>,
    #[serde(default)]
    pub allowed_capabilities: Vec<String>,
    #[serde(default)]
    pub allowed_destinations: Vec<String>,
    #[serde(default)]
    pub allow_external_writes: bool,
    #[serde(default)]
    pub allow_child_spawning: bool,
}

impl Default for SwarmPolicy {
    fn default() -> Self {
        Self {
            require_review_for_writes: false,
            require_review_for_consequential: true,
            allowed_models: Vec::new(),
            allowed_capabilities: Vec::new(),
            allowed_destinations: Vec::new(),
            allow_external_writes: true,
            allow_child_spawning: false,
        }
    }
}

impl SwarmPolicy {
    pub fn allows_capability(&self, capability: &str) -> bool {
        self.allowed_capabilities.is_empty()
            || self
                .allowed_capabilities
                .iter()
                .any(|item| item == capability)
    }

    pub fn allows_destination(&self, destination: &str) -> bool {
        self.allowed_destinations.is_empty()
            || self
                .allowed_destinations
                .iter()
                .any(|item| item == destination)
    }

    pub fn requires_review(&self, risk: SwarmRisk) -> bool {
        (risk >= SwarmRisk::Write && self.require_review_for_writes)
            || (risk == SwarmRisk::Consequential && self.require_review_for_consequential)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SwarmPlan {
    pub id: Uuid,
    pub parent_seat: Uuid,
    pub task_id: Option<Uuid>,
    pub commitment_id: Option<Uuid>,
    pub title: String,
    pub objective: String,
    pub topology: SwarmTopology,
    #[serde(default)]
    pub nodes: Vec<SwarmNode>,
    #[serde(default)]
    pub budget: SwarmBudget,
    #[serde(default)]
    pub policy: SwarmPolicy,
    pub revision: i64,
}

impl SwarmPlan {
    /// Return nodes that can be dispatched from the observed child states.
    /// Dependencies must have at least one successful child and a node is
    /// returned only once, even if a prior attempt failed.
    pub fn ready_nodes<'a>(&'a self, children: &[SwarmChild]) -> Vec<&'a str> {
        let finished = |id: &str| {
            children
                .iter()
                .any(|c| c.node_id == id && c.state == "finished")
        };
        self.nodes
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                self.topology != SwarmTopology::Sequential
                    || self.nodes[..*index].iter().all(|n| finished(&n.id))
            })
            .map(|(_, node)| node)
            .filter(|node| !children.iter().any(|child| child.node_id == node.id))
            .filter(|node| {
                node.depends_on.iter().all(|dependency| {
                    children
                        .iter()
                        .any(|child| child.node_id == *dependency && child.state == "finished")
                })
            })
            .map(|node| node.id.as_str())
            .collect()
    }

    /// Return the first missing condition that prevents a run from being
    /// marked complete. Completion is evidence-driven: every node needs a
    /// successful child, required evidence must be verified, and evaluator or
    /// approval nodes need an independent passing evaluation.
    pub fn completion_blocker(
        &self,
        children: &[SwarmChild],
        evidence: &[SwarmEvidence],
        evaluations: &[SwarmEvaluation],
    ) -> Option<&'static str> {
        if children.iter().any(|child| {
            child.state == "queued" || child.state == "running" || child.state == "paused"
        }) {
            return Some("swarm has active children");
        }
        for node in &self.nodes {
            let node_children: Vec<_> = children
                .iter()
                .filter(|child| child.node_id == node.id)
                .collect();
            if !node_children.iter().any(|child| child.state == "finished") {
                return Some("swarm node has no successful child");
            }
            for required in &node.required_evidence {
                if !evidence
                    .iter()
                    .any(|item| item.node_id == node.id && item.kind == *required && item.verified)
                {
                    return Some("swarm node is missing verified evidence");
                }
            }
            if matches!(
                node.kind,
                SwarmNodeKind::Evaluator | SwarmNodeKind::Approval
            ) && !evaluations.iter().any(|evaluation| {
                evaluation.node_id.as_deref() == Some(node.id.as_str())
                    && evaluation.status == "passed"
                    && evaluation.independent
            }) {
                return Some("swarm node is missing an independent passing evaluation");
            }
        }
        None
    }

    pub fn check_node_action(
        &self,
        node_id: &str,
        capability: &str,
        destination: &str,
    ) -> Result<bool, crate::Error> {
        let node = self
            .nodes
            .iter()
            .find(|node| node.id == node_id)
            .ok_or(crate::Error::Invalid("unknown swarm node"))?;
        if !node.capabilities.iter().any(|item| item == capability) {
            return Err(crate::Error::NotGranted);
        }
        if !self.policy.allows_capability(capability)
            || !self.policy.allows_destination(destination)
        {
            return Err(crate::Error::NotGranted);
        }
        Ok(self.policy.requires_review(node.risk))
    }

    pub fn validate(&self) -> Result<(), crate::Error> {
        if self.revision < 1 || self.parent_seat.is_nil() || self.id.is_nil() {
            return Err(crate::Error::Invalid("swarm identity"));
        }
        if self.task_id.is_none() && self.commitment_id.is_none() {
            return Err(crate::Error::Invalid("swarm owner target"));
        }
        if self.title.trim().is_empty()
            || self.title.len() > 220
            || self.objective.trim().is_empty()
            || self.objective.len() > 16_384
            || self.nodes.is_empty()
            || self.nodes.len() > self.budget.max_children as usize
            || !self.budget.validate()
        {
            return Err(crate::Error::Invalid("swarm limits or objective"));
        }
        if self.policy.allow_child_spawning && self.budget.max_depth == 0 {
            return Err(crate::Error::Invalid("swarm recursion policy"));
        }
        let ids: BTreeSet<_> = self.nodes.iter().map(|node| node.id.as_str()).collect();
        if ids.len() != self.nodes.len()
            || ids.iter().any(|id| !valid_id(id))
            || self.nodes.iter().any(|node| {
                node.title.trim().is_empty()
                    || node.title.len() > 220
                    || node.max_attempts == 0
                    || node.max_attempts > self.budget.max_retries.saturating_add(1)
                    || node.capabilities.iter().any(|cap| !valid_id(cap))
                    || node.targets.len() > 64
                    || node
                        .targets
                        .iter()
                        .any(|t| t.connection.is_nil() || !crate::valid_resource(&t.resource))
                    || node.required_evidence.iter().any(|item| !valid_id(item))
                    || node.allow_spawn && !self.policy.allow_child_spawning
            })
        {
            return Err(crate::Error::Invalid("swarm node"));
        }
        for (index, node) in self.nodes.iter().enumerate() {
            if self.topology == SwarmTopology::Sequential
                && node
                    .depends_on
                    .iter()
                    .any(|id| !self.nodes[..index].iter().any(|n| &n.id == id))
            {
                return Err(crate::Error::Invalid(
                    "sequential dependency must precede node",
                ));
            }
            if node
                .depends_on
                .iter()
                .any(|dependency| dependency == &node.id || !ids.contains(dependency.as_str()))
            {
                return Err(crate::Error::Invalid("swarm dependency"));
            }
        }
        if self
            .policy
            .allowed_capabilities
            .iter()
            .any(|cap| !valid_id(cap))
            || self
                .policy
                .allowed_models
                .iter()
                .any(|model| !valid_id(model))
            || self
                .policy
                .allowed_destinations
                .iter()
                .any(|destination| destination.trim().is_empty())
        {
            return Err(crate::Error::Invalid("swarm policy"));
        }
        let mut indegree: BTreeMap<&str, usize> = self
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), node.depends_on.len()))
            .collect();
        let mut outgoing: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for node in &self.nodes {
            for dependency in &node.depends_on {
                outgoing.entry(dependency).or_default().push(&node.id);
            }
        }
        let mut ready: VecDeque<&str> = indegree
            .iter()
            .filter_map(|(id, degree)| (*degree == 0).then_some(*id))
            .collect();
        let mut visited = 0;
        while let Some(id) = ready.pop_front() {
            visited += 1;
            for next in outgoing.get(id).into_iter().flatten() {
                let degree = indegree.get_mut(next).expect("validated node");
                *degree -= 1;
                if *degree == 0 {
                    ready.push_back(next);
                }
            }
        }
        if visited != self.nodes.len() {
            return Err(crate::Error::Invalid("swarm cycle"));
        }
        Ok(())
    }

    pub fn digest(&self) -> String {
        sha256(&canonical_json(
            &serde_json::to_value(self).expect("serializable swarm"),
        ))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SwarmRun {
    pub id: Uuid,
    pub plan_id: Uuid,
    pub plan_revision: i64,
    pub plan_digest: String,
    pub status: SwarmStatus,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub spent_micros: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub active_children: u16,
    pub reserved_provider_micros: u64,
    pub reserved_tool_calls: u32,
    pub reserved_messages: u32,
    pub reserved_storage_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SwarmChild {
    pub id: Uuid,
    pub run_id: Uuid,
    pub node_id: String,
    pub task_id: Option<Uuid>,
    pub execution_id: Uuid,
    #[serde(default, skip_serializing_if = "Uuid::is_nil")]
    pub lease_token: Uuid,
    pub state: String,
    pub seat_id: Option<Uuid>,
    pub grant_digest: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SwarmMessage {
    pub id: Uuid,
    pub run_id: Uuid,
    pub source_node: String,
    pub destination_node: Option<String>,
    pub kind: SwarmMessageKind,
    pub audience: String,
    pub payload: Value,
    pub payload_digest: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SwarmEvent {
    pub id: Uuid,
    pub run_id: Uuid,
    pub sequence: i64,
    pub kind: SwarmEventKind,
    pub node_id: Option<String>,
    pub actor_seat: Option<Uuid>,
    pub details: Value,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SwarmEvidence {
    pub id: Uuid,
    pub run_id: Uuid,
    pub node_id: String,
    pub kind: String,
    pub digest: String,
    pub source_revision: Option<String>,
    pub artifact_id: Option<Uuid>,
    pub verified: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SwarmSnapshot {
    pub run: SwarmRun,
    pub children: Vec<SwarmChild>,
    pub messages: Vec<SwarmMessage>,
    pub events: Vec<SwarmEvent>,
    pub evidence: Vec<SwarmEvidence>,
    pub evaluations: Vec<SwarmEvaluation>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SwarmEvaluation {
    pub id: Uuid,
    pub run_id: Uuid,
    pub node_id: Option<String>,
    pub evaluator: String,
    pub status: String,
    pub independent: bool,
    pub details_digest: String,
}
