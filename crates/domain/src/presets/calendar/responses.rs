use super::{ArgType, Argument, Event, Operation, RESPONSES, Version, read};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

pub fn google_responses() -> Operation {
    responses(&["calendars", ":resource", "events"])
}

pub fn graph_responses() -> Operation {
    responses(&["me", "calendar", "events"])
}

fn responses(path: &[&str]) -> Operation {
    let mut op = read(RESPONSES, path, 1);
    for (name, kind) in [("attendees", ArgType::List), ("previous", ArgType::Object)] {
        op.arguments.insert(
            name.into(),
            Argument {
                kind,
                required: true,
                allowed: vec![],
            },
        );
    }
    op
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Pending,
    Accepted,
    Tentative,
    Declined,
}

/// The organizer's calendar status at one instant. No message, attendance
/// record, proposed alternative, guest comment, or authority is implied.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    attempt: Uuid,
    invitation_attempt: Uuid,
    event_id: String,
    observed_at: DateTime<Utc>,
    etag: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    change_key: Option<String>,
    responses: BTreeMap<String, Reply>,
}

impl Snapshot {
    pub fn record(
        event: &Event<'_>,
        attempt: Uuid,
        version: Version<'_>,
        responses: BTreeMap<String, Reply>,
    ) -> Option<Value> {
        let old = event.previous?;
        if !responses
            .keys()
            .map(String::as_str)
            .eq(event.attendees.iter().copied())
        {
            return None;
        }
        serde_json::to_value(Self {
            attempt,
            invitation_attempt: old.attempt,
            event_id: old.id.to_owned(),
            observed_at: Utc::now(),
            etag: version.etag.into(),
            change_key: version.change_key.map(str::to_owned),
            responses,
        })
        .ok()
    }

    pub fn valid(event: &Event<'_>, attempt: Uuid, provider: &str, proof: &Value) -> bool {
        let Some(old) = event.previous else {
            return false;
        };
        let Ok(snapshot) = serde_json::from_value::<Self>(proof.clone()) else {
            return false;
        };
        snapshot.attempt == attempt
            && snapshot.invitation_attempt == old.attempt
            && snapshot.event_id == old.id
            && snapshot
                .responses
                .keys()
                .map(String::as_str)
                .eq(event.attendees.iter().copied())
            && Version::from_receipt(provider, proof).is_some()
            && serde_json::to_value(snapshot).ok().as_ref() == Some(proof)
    }
}
