//! The organizer and entire audience are a grant boundary. The broker owns
//! event IDs, recipient notification settings and the recovery marker.
use super::{ArgType, Argument, Method, Operation, Verification, read};
use crate::{Effect, Grant, canonical_json, sha256};
use chrono::{DateTime, FixedOffset};
use serde_json::{Value, json};
use std::collections::BTreeSet;

mod cancellation;
mod responses;
pub use cancellation::{
    CancellationStatus, MeetingState, google_cancellation_status, graph_cancellation_status,
};
pub use responses::{Reply, Snapshot, google_responses, graph_responses};

pub const GOOGLE: &str = "google.calendar";
pub const GRAPH: &str = "microsoft.graph";
pub const CREATE: &str = "calendar.event.create";
pub const RESCHEDULE: &str = "calendar.event.reschedule";
pub const RESPONSES: &str = "calendar.event.responses";
pub const CANCELLATION_STATUS: &str = "calendar.event.cancellation_status";
pub const CONDITIONAL: &str = "conditional_updates_verified";

pub fn scheduling(capability: &str) -> bool {
    matches!(capability, CREATE | RESCHEDULE)
}

pub fn invitation(capability: &str) -> bool {
    scheduling(capability) || observation(capability)
}

pub fn observation(capability: &str) -> bool {
    matches!(capability, RESPONSES | CANCELLATION_STATUS)
}

#[derive(Clone, Copy)]
pub enum Hold {
    Owner,
    TimeZone,
    Original,
    Replies,
    Status,
    NotVisible,
    Availability,
    Authorization,
    TooLate,
    Conflict,
    Refusal,
}

impl Hold {
    pub fn event(self) -> &'static str {
        match self {
            Self::Owner => "calendar.owner_not_verified",
            Self::TimeZone => "calendar.time_zone_not_verified",
            Self::Original => "calendar.original_invitation_not_verified",
            Self::Replies => "calendar.responses_not_verified",
            Self::Status => "calendar.cancellation_status_not_verified",
            Self::NotVisible => "calendar.invitation_not_visible",
            Self::Availability => "calendar.availability_not_confirmed",
            Self::Authorization => "calendar.authorization_changed",
            Self::TooLate => "calendar.start_time_passed",
            Self::Conflict => "calendar.concurrent_update",
            Self::Refusal => "calendar.provider_declined",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version<'a> {
    pub etag: &'a str,
    pub change_key: Option<&'a str>,
}

impl<'a> Version<'a> {
    pub fn from_provider(provider: &str, event: &'a Value) -> Option<Self> {
        match provider {
            GOOGLE => Self::parse(provider, &event["etag"], &Value::Null),
            GRAPH => Self::parse(provider, &event["@odata.etag"], &event["changeKey"]),
            _ => None,
        }
    }

    pub fn from_receipt(provider: &str, proof: &'a Value) -> Option<Self> {
        Self::parse(provider, &proof["etag"], &proof["change_key"])
    }

    fn parse(provider: &str, tag: &'a Value, key: &'a Value) -> Option<Self> {
        let etag = tag.as_str()?;
        let (quoted, change_key) = match provider {
            GOOGLE if key.is_null() => (etag, None),
            GRAPH => {
                let key = key.as_str()?;
                if !(1..=512).contains(&key.len())
                    || !key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"+/=_-".contains(&b))
                {
                    return None;
                }
                (etag.strip_prefix("W/").unwrap_or(etag), Some(key))
            }
            _ => return None,
        };
        (quoted.len() > 2 && crate::integrations::strong_etag(quoted))
            .then_some(Self { etag, change_key })
    }

    pub fn record(self, proof: &mut Value) {
        proof["etag"] = json!(self.etag);
        if let Some(key) = self.change_key {
            proof["change_key"] = json!(key);
        }
    }
}

pub fn google_create() -> Operation {
    let mut op = create(&["calendars", ":resource", "events"]);
    op.fixed_query = [("sendUpdates".into(), "all".into())].into();
    op
}

pub fn graph_create() -> Operation {
    create(&["me", "calendar", "events"])
}

pub fn google_reschedule() -> Operation {
    reschedule(google_create())
}

pub fn graph_reschedule() -> Operation {
    let mut op = reschedule(graph_create());
    op.arguments.insert(
        CONDITIONAL.into(),
        Argument {
            kind: ArgType::Boolean,
            required: true,
            allowed: vec![json!(true)],
        },
    );
    op
}

fn reschedule(mut op: Operation) -> Operation {
    op.capability = RESCHEDULE.into();
    op.method = Method::Patch;
    // Only the typed adapter can append the already-proven event ID.
    op.arguments.insert(
        "previous".into(),
        Argument {
            kind: ArgType::Object,
            required: true,
            allowed: vec![],
        },
    );
    op
}

pub fn registered(provider: &str, op: &Operation) -> bool {
    match provider {
        GOOGLE => {
            op == &google_create()
                || op == &google_reschedule()
                || op == &google_responses()
                || op == &google_cancellation_status()
        }
        GRAPH => {
            op == &graph_create()
                || op == &graph_reschedule()
                || op == &graph_responses()
                || op == &graph_cancellation_status()
        }
        _ => false,
    }
}

pub fn endpoint(provider: &str, host: &str, port: Option<u16>, path: &str) -> bool {
    let local = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    match provider {
        GOOGLE => {
            matches!(path, "/calendar/v3" | "/calendar/v3/")
                && (local || (host == "www.googleapis.com" && port.is_none()))
        }
        GRAPH => {
            local
                || (host == "graph.microsoft.com"
                    && port.is_none()
                    && matches!(path, "/v1.0" | "/v1.0/"))
        }
        _ => false,
    }
}

fn create(path: &[&str]) -> Operation {
    let mut op = read(CREATE, path, 1);
    op.method = Method::Post;
    op.arguments = ["title", "start", "end", "time_zone", "attendees"]
        .into_iter()
        .map(|name| {
            (
                name.into(),
                Argument {
                    kind: if name == "attendees" {
                        ArgType::List
                    } else {
                        ArgType::Text
                    },
                    required: true,
                    allowed: vec![],
                },
            )
        })
        .collect();
    op.verification = Verification::Readback {
        path: op.path.clone(),
        pointer: "/title".into(),
        argument: "title".into(),
    };
    op
}

fn address(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    value.len() <= 192
        && !local.is_empty()
        && local.len() <= 64
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._+-".contains(&b))
        && domain.contains('.')
        && domain.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

fn audience<'a>(organizer: &str, value: &'a Value) -> Option<BTreeSet<&'a str>> {
    let values = value.as_array()?;
    if !address(organizer) || !(1..=20).contains(&values.len()) {
        return None;
    }
    let mut attendees = BTreeSet::new();
    for value in values {
        let person = value.as_str()?;
        if person == organizer || !address(person) || !attendees.insert(person) {
            return None;
        }
    }
    Some(attendees)
}

pub fn valid_grant(provider: &str, grant: &Grant) -> bool {
    matches!(provider, GOOGLE | GRAPH)
        && invitation(&grant.capability)
        && (provider != GRAPH
            || grant.capability != RESCHEDULE
            || grant
                .arguments
                .get(CONDITIONAL)
                .is_some_and(|values| values.as_slice() == [json!(true)]))
        && !grant.include_children
        && (observation(&grant.capability) || grant.require_review)
        && grant.arguments.get("attendees").is_some_and(
            |sets| matches!(sets.as_slice(),[list] if audience(&grant.resource,list).is_some()),
        )
}

pub struct Event<'a> {
    pub organizer: &'a str,
    pub title: &'a str,
    pub start: DateTime<FixedOffset>,
    pub end: DateTime<FixedOffset>,
    pub zone: &'a str,
    pub attendees: BTreeSet<&'a str>,
    pub previous: Option<Previous<'a>>,
}

#[derive(Clone, Copy)]
pub struct Previous<'a> {
    pub id: &'a str,
    pub attempt: uuid::Uuid,
    pub transaction_id: Option<uuid::Uuid>,
    pub start: DateTime<FixedOffset>,
    pub end: DateTime<FixedOffset>,
    pub version: Version<'a>,
}

fn graph_id(id: &str) -> bool {
    (1..=1024).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_+=".contains(&b))
}

impl<'a> Previous<'a> {
    fn parse(provider: &str, proof: &'a Value) -> Option<Self> {
        let id = proof["event_id"].as_str()?;
        let transaction_id = match provider {
            GRAPH if graph_id(id) => Some(proof["transaction_id"].as_str()?.parse().ok()?),
            GOOGLE
                if id.len() == 66
                    && id.starts_with("oe")
                    && id[2..].bytes().all(|c| c.is_ascii_hexdigit()) =>
            {
                None
            }
            _ => return None,
        };
        Some(Self {
            id,
            transaction_id,
            attempt: proof["attempt"].as_str()?.parse().ok()?,
            start: instant(&proof["start"])?,
            end: instant(&proof["end"])?,
            version: Version::from_receipt(provider, proof)?,
        })
    }

    pub fn changed(&self, version: Version<'_>) -> bool {
        self.version.etag != version.etag
            && (self.version.change_key.is_none() || self.version.change_key != version.change_key)
    }
}

fn instant(value: &Value) -> Option<DateTime<FixedOffset>> {
    let raw = value.as_str()?;
    if !matches!(raw.len(), 20 | 25)
        || raw.ends_with("-00:00")
        || raw.as_bytes().get(10) != Some(&b'T')
        || raw.get(17..19) != Some("00")
        || !(raw.ends_with('Z') || matches!(raw.as_bytes().get(19), Some(b'+' | b'-')))
    {
        return None;
    }
    DateTime::parse_from_rfc3339(raw).ok()
}

impl<'a> Event<'a> {
    pub fn parse(effect: &'a Effect, provider: &str) -> Option<Self> {
        if !invitation(&effect.capability) || !matches!(provider, GOOGLE | GRAPH) {
            return None;
        }
        let organizer = effect.target.resource.as_str();
        let observing = observation(&effect.capability);
        let field = |name: &str| {
            if observing {
                effect.arguments.get("previous")?.get(name)
            } else {
                effect.arguments.get(name)
            }
        };
        let title = field("title")?.as_str()?;
        let zone = field("time_zone")?.as_str()?;
        let start = instant(field("start")?)?;
        let end = instant(field("end")?)?;
        let attendees = audience(organizer, effect.arguments.get("attendees")?)?;
        if title.trim() != title
            || title.is_empty()
            || title.len() > 180
            || title.chars().any(char::is_control)
            || zone.len() > 80
            || (zone != "UTC" && !zone.contains('/'))
            || !zone
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
            || !(1..=480).contains(&(end - start).num_minutes())
        {
            return None;
        }
        let previous = if observing || effect.capability == RESCHEDULE {
            let proof = effect.arguments.get("previous")?;
            let previous = Previous::parse(provider, proof)?;
            if (observing && effect.arguments.len() != 2)
                || (!observing && effect.arguments.len() != 6 + usize::from(provider == GRAPH))
                || (!observing && provider == GRAPH && effect.arguments.get(CONDITIONAL)? != true)
                || proof["status"] != "confirmed"
                || proof["organizer"] != organizer
                || proof["title"] != title
                || proof["time_zone"] != zone
                || audience(organizer, &proof["attendees"])? != attendees
                || previous.start >= previous.end
                // Free/busy cannot separate the existing appointment from
                // another conflict in the same window.
                || (!observing && start < previous.end && previous.start < end)
            {
                return None;
            }
            Some(previous)
        } else if effect.arguments.len() == 5 {
            None
        } else {
            return None;
        };
        Some(Self {
            organizer,
            title,
            start,
            end,
            zone,
            attendees,
            previous,
        })
    }

    // The same business event maps to the same Google-compatible ID even
    // across retries and changed guest ordering. The separate private
    // attempt marker proves which journal entry actually created it.
    pub fn google_id(&self) -> String {
        if let Some(previous) = self.previous {
            return previous.id.into();
        }
        let value = json!([
            "openemployee.google.event.v1",
            self.organizer,
            self.title,
            self.start.timestamp(),
            self.end.timestamp(),
            self.zone,
            self.attendees
        ]);
        format!("oe{}", sha256(&canonical_json(&value)))
    }

    pub fn receipt(&self, attempt: uuid::Uuid) -> Value {
        let mut proof = json!({"event_id":self.google_id(),"organizer":self.organizer,"title":self.title,
            "start":self.start,"end":self.end,"time_zone":self.zone,"attendees":self.attendees,
            "status":"confirmed","attempt":attempt});
        if let Some(old) = self.previous {
            let mut previous = json!({"start":old.start, "end":old.end, "attempt":old.attempt});
            old.version.record(&mut previous);
            proof["previous"] = previous;
        }
        proof
    }

    pub fn graph_receipt(&self, attempt: uuid::Uuid, id: &str) -> Option<Value> {
        if !graph_id(id) || self.previous.is_some_and(|old| old.id != id) {
            return None;
        }
        let mut value = self.receipt(attempt);
        value["event_id"] = json!(id);
        value["transaction_id"] = json!(
            self.previous
                .and_then(|old| old.transaction_id)
                .unwrap_or(attempt)
        );
        Some(value)
    }
}
