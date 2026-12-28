use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Error, valid_id};

/// A required proof can narrow a review, never replace a human decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewProof {
    pub provider: String,
    pub tenant: String,
    pub public_key: String,
    pub capabilities: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostIdentity {
    pub machine_id: Uuid,
    pub image_sha256: String,
    pub backend: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceProof {
    pub provider: String,
    pub tenant: String,
    pub public_key: String,
    pub hosts: BTreeMap<String, HostIdentity>,
}

fn valid_reporter(provider: &str, tenant: &str, key: &str) -> bool {
    valid_id(provider)
        && valid_id(tenant)
        && key.len() == 43
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Restrictions persisted by an authorized control plane. Core enforces saved
/// rules even when the component that authored them is no longer available.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompanyControls {
    #[serde(default)]
    pub require_release_signoff: bool,
    #[serde(default)]
    pub deny_capabilities: BTreeSet<String>,
    #[serde(default)]
    pub require_review: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_proof: Option<ReviewProof>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_proof: Option<WorkspaceProof>,
    #[serde(default)]
    pub deny_model_sources: BTreeSet<String>,
}

impl CompanyControls {
    pub fn validate(&self) -> Result<(), Error> {
        for ids in [
            &self.deny_capabilities,
            &self.require_review,
            &self.deny_model_sources,
        ] {
            if ids.len() > 1024 || ids.iter().any(|name| !valid_id(name)) {
                return Err(Error::Invalid("company control rules"));
            }
        }
        if let Some(proof) = &self.review_proof
            && (!valid_reporter(&proof.provider, &proof.tenant, &proof.public_key)
                || proof.capabilities.is_empty()
                || !proof.capabilities.is_subset(&self.require_review))
        {
            return Err(Error::Invalid("review proof rules"));
        }
        if let Some(guard) = &self.workspace_proof {
            let mut ids = BTreeSet::new();
            if !valid_reporter(&guard.provider, &guard.tenant, &guard.public_key)
                || self
                    .review_proof
                    .as_ref()
                    .is_some_and(|r| r.public_key == guard.public_key)
                || guard.hosts.is_empty()
                || guard.hosts.len() > 64
                || guard.hosts.iter().any(|(name, host)| {
                    !valid_id(name)
                        || host.machine_id.is_nil()
                        || !ids.insert(host.machine_id)
                        || host.image_sha256.len() != 64
                        || !host
                            .image_sha256
                            .bytes()
                            .all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
                        || !matches!(
                            host.backend.as_str(),
                            "simulated" | "libvirt" | "windows_attached" | "windows_provisioned"
                        )
                })
            {
                return Err(Error::Invalid("workspace proof rules"));
            }
        }
        Ok(())
    }

    pub fn requires_proof(&self, capability: &str) -> bool {
        self.review_proof
            .as_ref()
            .is_some_and(|proof| proof.capabilities.contains(capability))
    }

    pub fn allows_source(&self, source: &str) -> bool {
        !self.deny_model_sources.contains(source)
    }

    pub fn allows_effect(&self, capability: &str) -> bool {
        !self.deny_capabilities.contains(capability)
    }
}
