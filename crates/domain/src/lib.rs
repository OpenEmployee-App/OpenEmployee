use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub mod browser;
pub mod browser_handoff;
pub mod calculation;
pub mod content;
pub mod controls;
pub mod guest;
pub mod integrations;
pub mod openapi;
pub mod presets;
pub mod provenance;
pub mod swarm;
pub mod transform;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("unsupported role schema version")]
    SchemaVersion,
    #[error("the effect is not granted to this seat")]
    NotGranted,
    #[error("a fixture capability cannot be used for live effects")]
    FixtureOnly,
    #[error("the task is pinned to a different policy revision")]
    StalePolicy,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Replay,
    Shadow,
    Supervised,
    Autonomous,
}

impl Mode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Replay => "replay",
            Self::Shadow => "shadow",
            Self::Supervised => "supervised",
            Self::Autonomous => "autonomous",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    Read,
    Write,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub connection: Uuid,
    pub resource: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Effect {
    pub capability: String,
    pub target: Target,
    pub arguments: BTreeMap<String, Value>,
}

impl Effect {
    pub fn check(&self) -> Result<(), Error> {
        if !valid_id(&self.capability) {
            return Err(Error::Invalid("capability name"));
        }
        if !valid_resource(&self.target.resource) {
            return Err(Error::Invalid("target resource"));
        }
        if self.arguments.len() > 64
            || self.arguments.keys().any(|key| !valid_id(key))
            || serde_json::to_vec(self).expect("serializable effect").len() > 65_536
        {
            return Err(Error::Invalid("effect arguments"));
        }
        Ok(())
    }

    pub fn digest(&self, task: Uuid, revision: i64, policy_revision: i64) -> String {
        // Bind a review to this task and policy as well as its complete effect.
        let value = serde_json::json!([task, revision, policy_revision, self]);
        hex::encode(Sha256::digest(canonical_json(&value)))
    }
}

pub fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn canonical_json(value: &Value) -> Vec<u8> {
    fn write(value: &Value, bytes: &mut Vec<u8>) {
        match value {
            Value::Object(map) => {
                bytes.push(b'{');
                let keys: BTreeSet<_> = map.keys().collect();
                for (index, key) in keys.into_iter().enumerate() {
                    if index > 0 {
                        bytes.push(b',');
                    }
                    serde_json::to_writer(&mut *bytes, key).expect("serializable key");
                    bytes.push(b':');
                    write(&map[key], bytes);
                }
                bytes.push(b'}');
            }
            Value::Array(list) => {
                bytes.push(b'[');
                for (index, item) in list.iter().enumerate() {
                    if index > 0 {
                        bytes.push(b',');
                    }
                    write(item, bytes);
                }
                bytes.push(b']');
            }
            primitive => serde_json::to_writer(bytes, primitive).expect("serializable primitive"),
        }
    }
    let mut bytes = Vec::new();
    write(value, &mut bytes);
    bytes
}

pub fn valid_id(s: &str) -> bool {
    (1..=96).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

/// A human-readable task outcome must fit the store and PostgreSQL text.
pub fn valid_outcome_report(report: &str) -> bool {
    report.len() <= 8192 && !report.trim().is_empty() && !report.contains('\0')
}

pub fn valid_resource(s: &str) -> bool {
    !s.is_empty() && s.len() <= 384 && s.split('/').all(valid_resource_part)
}

pub fn valid_resource_part(s: &str) -> bool {
    (1..=192).contains(&s.len())
        && !matches!(s, "." | "..")
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-:@=+!~".contains(&c))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub capability: String,
    pub connection: Uuid,
    pub resource: String,
    #[serde(default)]
    pub include_children: bool,
    #[serde(default)]
    pub require_review: bool,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub arguments: BTreeMap<String, Vec<Value>>,
}

impl Grant {
    pub fn matches(&self, effect: &Effect, now: DateTime<Utc>) -> bool {
        self.capability == effect.capability
            && self.connection == effect.target.connection
            && self.expires_at.is_none_or(|expiry| expiry > now)
            && self.arguments.iter().all(|(name, allowed)| {
                effect
                    .arguments
                    .get(name)
                    .is_some_and(|value| allowed.contains(value))
            })
            && (self.resource == effect.target.resource
                || (self.include_children
                    && effect
                        .target
                        .resource
                        .strip_prefix(&self.resource)
                        .is_some_and(|tail| tail.starts_with('/'))))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Review {
    pub actor: Uuid,
    pub digest: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Preview,
    Simulate,
    Dispatch,
    AwaitReview,
}

pub struct Authority<'a> {
    pub mode: Mode,
    pub effect_kind: EffectKind,
    pub fixture_tool: bool,
    pub policy_revision: i64,
    pub current_policy_revision: i64,
    pub digest: &'a str,
    pub grants: &'a [Grant],
    pub review: Option<&'a Review>,
    pub now: DateTime<Utc>,
}

pub fn authorize(effect: &Effect, auth: Authority<'_>) -> Result<Decision, Error> {
    effect.check()?;
    if auth.policy_revision != auth.current_policy_revision {
        return Err(Error::StalePolicy);
    }
    let matching: Vec<_> = auth
        .grants
        .iter()
        .filter(|grant| grant.matches(effect, auth.now))
        .collect();
    if matching.is_empty() {
        return Err(Error::NotGranted);
    }
    if auth.mode == Mode::Shadow && auth.effect_kind == EffectKind::Write {
        return Ok(Decision::Preview);
    }
    if (auth.mode == Mode::Replay) != auth.fixture_tool {
        return Err(Error::FixtureOnly);
    }
    let reviewed = auth
        .review
        .is_some_and(|review| review.digest == auth.digest && review.expires_at > auth.now);
    let needs_review = matching.iter().any(|grant| grant.require_review)
        || (auth.mode == Mode::Supervised && auth.effect_kind == EffectKind::Write);
    if needs_review && !reviewed {
        return Ok(Decision::AwaitReview);
    }
    Ok(if auth.mode == Mode::Replay {
        Decision::Simulate
    } else {
        Decision::Dispatch
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Duty {
    pub id: String,
    pub description: String,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ToolModule {
    pub name: String,
    pub sha256: String,
    // Keep old scalar role digests stable; every new input kind changes the release.
    #[serde(default, skip_serializing_if = "transform::TransformKind::is_integer")]
    pub input: transform::TransformKind,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverySource {
    OpenCommitments,
    ProcedureChanges,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryRule {
    pub source: DiscoverySource,
    pub duty: String,
    pub cadence_minutes: u16,
    pub horizon_minutes: u16,
    pub daily_limit: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RolePack {
    pub schema_version: u32,
    pub role: String,
    pub title: String,
    pub mission: String,
    pub duties: Vec<Duty>,
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub tool_modules: Vec<ToolModule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub browser_guides: Vec<browser::BrowserGuide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery: Option<DiscoveryRule>,
    #[serde(
        default,
        skip_serializing_if = "presets::issue_create::Rule::selective"
    )]
    pub issue_publication: presets::issue_create::Rule,
}

impl RolePack {
    pub fn validate(&self) -> Result<(), Error> {
        if self.schema_version != 1 {
            return Err(Error::SchemaVersion);
        }
        if !valid_id(&self.role) || !nonempty(&self.title, 160) || !nonempty(&self.mission, 8192) {
            return Err(Error::Invalid("role identity"));
        }
        let mut duties = BTreeSet::new();
        if self.duties.is_empty()
            || self.duties.len() > 128
            || self.duties.iter().any(|duty| {
                !valid_id(&duty.id)
                    || !duties.insert(&duty.id)
                    || !nonempty(&duty.description, 4000)
                    || duty.evidence.is_empty()
                    || duty.evidence.len() > 32
                    || duty.evidence.iter().any(|item| !nonempty(item, 1200))
            })
        {
            return Err(Error::Invalid("role duties or evidence"));
        }
        if let Some(rule) = &self.discovery
            && (!duties.contains(&rule.duty)
                || !(5..=1440).contains(&rule.cadence_minutes)
                || !(1..=10_080).contains(&rule.horizon_minutes)
                || !(1..=24).contains(&rule.daily_limit))
        {
            return Err(Error::Invalid(
                "discovery duty, cadence, horizon or daily limit",
            ));
        }
        let caps: BTreeSet<_> = self.capabilities.iter().collect();
        if self.capabilities.len() > 128
            || caps.len() != self.capabilities.len()
            || caps.iter().any(|cap| !valid_id(cap))
        {
            return Err(Error::Invalid("role capabilities"));
        }
        self.issue_publication.validate(&self.capabilities)?;
        let mut guides = BTreeSet::new();
        if self.browser_guides.len() > 32
            || self.browser_guides.iter().any(|guide| {
                !guide.valid()
                    || !duties.contains(&guide.duty)
                    || !caps.contains(&guide.capability)
                    || !self
                        .capabilities
                        .iter()
                        .any(|cap| cap == "workspace.browser")
                    || !guides.insert(&guide.capability)
            })
        {
            return Err(Error::Invalid("browser guide"));
        }
        let mut modules = BTreeSet::new();
        if self.tool_modules.len() > 32
            || self.tool_modules.iter().any(|module| {
                !valid_id(&module.name)
                    || !modules.insert(&module.name)
                    || module.sha256.len() != 64
                    || !module
                        .sha256
                        .bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
                    || module.capabilities.iter().any(|cap| !caps.contains(cap))
            })
        {
            return Err(Error::Invalid("tool module declaration"));
        }
        Ok(())
    }

    pub fn digest(&self) -> String {
        let value = serde_json::to_value(self).expect("serializable role");
        sha256(&canonical_json(&value))
    }
}

fn nonempty(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max
}
