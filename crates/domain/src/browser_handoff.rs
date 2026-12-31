//! Explicit human takeover state for sensitive interactive browser work.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HandoffState {
    Pending,
    HumanActive,
    Returned,
    Expired,
    Revoked,
    Reconciliation,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BrowserHandoff {
    pub id: Uuid,
    pub task_id: Uuid,
    pub seat_id: Uuid,
    pub assigned_human: Uuid,
    pub task_revision: i64,
    pub origin: String,
    pub grant_digest: String,
    pub expires_at: DateTime<Utc>,
    pub state: HandoffState,
}

impl BrowserHandoff {
    pub fn validate(&self, now: DateTime<Utc>) -> Result<(), crate::Error> {
        if self.id.is_nil()
            || self.state != HandoffState::Pending
            || self.task_id.is_nil()
            || self.seat_id.is_nil()
            || self.assigned_human.is_nil()
            || self.task_revision < 1
            || self.grant_digest.len() != 64
            || !self
                .grant_digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            || !valid_origin(&self.origin)
            || self.expires_at <= now
            || self.expires_at > now + chrono::Duration::minutes(15)
        {
            return Err(crate::Error::Invalid("browser handoff"));
        }
        Ok(())
    }

    pub fn take_over(&mut self, human: Uuid, now: DateTime<Utc>) -> Result<(), crate::Error> {
        if human != self.assigned_human || self.state != HandoffState::Pending {
            return Err(crate::Error::Invalid("browser handoff assignee"));
        }
        if self.expires_at <= now {
            self.state = HandoffState::Expired;
            return Err(crate::Error::Invalid("browser handoff expired"));
        }
        self.state = HandoffState::HumanActive;
        Ok(())
    }

    pub fn resume(
        &mut self,
        task_revision: i64,
        grant_digest: &str,
        origin: &str,
        now: DateTime<Utc>,
    ) -> Result<(), crate::Error> {
        if self.state != HandoffState::HumanActive {
            return Err(crate::Error::Invalid("browser handoff is not active"));
        }
        if self.expires_at <= now {
            self.state = HandoffState::Expired;
            return Err(crate::Error::Invalid("browser handoff expired"));
        }
        if task_revision != self.task_revision
            || grant_digest != self.grant_digest
            || origin != self.origin
        {
            return Err(crate::Error::Invalid(
                "browser handoff authority changed; review again",
            ));
        }
        self.state = HandoffState::Returned;
        Ok(())
    }

    pub fn uncertain(&mut self) -> Result<(), crate::Error> {
        if self.state != HandoffState::HumanActive {
            return Err(crate::Error::Invalid("browser handoff is not active"));
        }
        self.state = HandoffState::Reconciliation;
        Ok(())
    }
}

fn valid_origin(origin: &str) -> bool {
    let Some(rest) = origin.strip_prefix("https://") else {
        return false;
    };
    if rest.is_empty() || rest.contains(['/', '?', '#', '@', ' ']) {
        return false;
    }
    let valid_port = |port: &str| {
        port.bytes().all(|byte| byte.is_ascii_digit())
            && port.parse::<u16>().is_ok_and(|number| number > 0)
    };
    if let Some(address) = rest.strip_prefix('[') {
        let Some((host, suffix)) = address.split_once(']') else {
            return false;
        };
        return host.parse::<std::net::Ipv6Addr>().is_ok()
            && (suffix.is_empty() || suffix.strip_prefix(':').is_some_and(valid_port));
    }
    let host = if let Some((host, port)) = rest.rsplit_once(':') {
        if !valid_port(port) {
            return false;
        }
        host
    } else {
        rest
    };
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && label
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && label
                .as_bytes()
                .last()
                .is_some_and(u8::is_ascii_alphanumeric)
    })
}
