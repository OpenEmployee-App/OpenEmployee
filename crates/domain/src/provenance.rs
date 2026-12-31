//! Source lineage carried into proposed actions and review decisions.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SourceTrust {
    Direct,
    Authorized,
    Untrusted,
    Missing,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SourceProvenance {
    pub source_id: Uuid,
    pub revision: String,
    pub trust: SourceTrust,
    pub introduced_destination: bool,
}

impl SourceProvenance {
    pub fn valid(&self) -> bool {
        !self.source_id.is_nil() && !self.revision.trim().is_empty() && self.revision.len() <= 256
    }

    pub fn requires_review(&self) -> bool {
        !matches!(self.trust, SourceTrust::Direct | SourceTrust::Authorized)
            || self.introduced_destination
    }
}
