//! A status reading is never a cancellation request, a notice to guests,
//! or evidence of which actor caused the provider's state.
use super::{
    CANCELLATION_STATUS, Event, Operation, Previous, Version, google_responses, graph_responses,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub fn google_cancellation_status() -> Operation {
    Operation {
        capability: CANCELLATION_STATUS.into(),
        ..google_responses()
    }
}

pub fn graph_cancellation_status() -> Operation {
    Operation {
        capability: CANCELLATION_STATUS.into(),
        ..graph_responses()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingState {
    Scheduled,
    Cancelled,
}

impl MeetingState {
    fn consistent(self, old: Previous<'_>, current: Version<'_>) -> bool {
        // The reviewed invitation was confirmed. Cancellation under that
        // same version is contradictory; a partial Graph change is ambiguous.
        (self == Self::Scheduled && old.version == current) || old.changed(current)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancellationStatus {
    attempt: Uuid,
    invitation_attempt: Uuid,
    event_id: String,
    observed_at: DateTime<Utc>,
    etag: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    change_key: Option<String>,
    status: MeetingState,
}

impl CancellationStatus {
    pub fn record(
        event: &Event<'_>,
        attempt: Uuid,
        version: Version<'_>,
        status: MeetingState,
    ) -> Option<Value> {
        let old = event.previous?;
        if !status.consistent(old, version) {
            return None;
        }
        serde_json::to_value(Self {
            attempt,
            invitation_attempt: old.attempt,
            event_id: old.id.to_owned(),
            observed_at: Utc::now(),
            etag: version.etag.into(),
            change_key: version.change_key.map(str::to_owned),
            status,
        })
        .ok()
    }

    pub fn valid(event: &Event<'_>, attempt: Uuid, provider: &str, proof: &Value) -> bool {
        let (Some(old), Some(current), Ok(status)) = (
            event.previous,
            Version::from_receipt(provider, proof),
            serde_json::from_value::<Self>(proof.clone()),
        ) else {
            return false;
        };
        status.attempt == attempt
            && status.invitation_attempt == old.attempt
            && status.event_id == old.id
            && status.status.consistent(old, current)
            && serde_json::to_value(status).ok().as_ref() == Some(proof)
    }
}
