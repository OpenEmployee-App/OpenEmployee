//! Calendar scheduling. No bearer credential or raw calendar response
//! enters a model prompt. A POST response alone is never a receipt.
use super::{Runtime, bounded_json, checked_endpoint};
use chrono::DateTime;
use openemployee_domain::presets::calendar::{
    self, CancellationStatus, Event, Hold, MeetingState, Previous, Reply, Snapshot, Version,
};
use openemployee_store::{Human, Lease, LivePermit, ProviderResult, Store};
use reqwest::{StatusCode, Url};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

mod graph;

enum Authority<'a> {
    Live(&'a Lease),
    Recovery(&'a Human),
}
struct Calendar<'a> {
    runtime: &'a Runtime,
    store: &'a Store,
    permit: &'a LivePermit,
    authority: Authority<'a>,
    token: &'a str,
    base: Url,
    event: Event<'a>,
}

fn timestamp(v: &Value, expected: chrono::DateTime<chrono::FixedOffset>) -> bool {
    v.as_str()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        == Some(expected)
}

impl<'a> Calendar<'a> {
    fn new(
        runtime: &'a Runtime,
        store: &'a Store,
        permit: &'a LivePermit,
        authority: Authority<'a>,
        token: Option<&'a str>,
    ) -> Option<Self> {
        let connection = permit.connection();
        let base = checked_endpoint(&connection.endpoint).ok()?;
        if !calendar::endpoint(
            &connection.provider,
            base.host_str()?,
            base.port(),
            base.path(),
        ) {
            return None;
        }
        Some(Self {
            runtime,
            store,
            permit,
            authority,
            token: token?,
            base,
            event: Event::parse(permit.effect(), &connection.provider)?,
        })
    }

    async fn check(&self) -> Option<()> {
        match self.authority {
            Authority::Live(lease) => self.store.recheck_record(lease, self.permit).await.ok(),
            Authority::Recovery(actor) => self
                .store
                .recheck_record_reconciliation(actor, self.permit)
                .await
                .ok(),
        }
    }

    fn url(&self, segments: &[&str]) -> Option<Url> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .extend(segments);
        Some(url)
    }

    async fn read(&self, builder: reqwest::RequestBuilder) -> Option<Value> {
        self.read_record(builder).await.ok()
    }

    async fn read_record(&self, builder: reqwest::RequestBuilder) -> Result<Value, Hold> {
        self.check().await.ok_or(Hold::Authorization)?;
        let response = builder
            .header(reqwest::header::CACHE_CONTROL, "no-cache")
            .bearer_auth(self.token)
            .send()
            .await
            .map_err(|_| Hold::Status)?;
        if matches!(response.status(), StatusCode::NOT_FOUND | StatusCode::GONE) {
            // A missing event can mean deletion, a moved record or lost
            // visibility. It is never a verified cancellation.
            return Err(Hold::NotVisible);
        }
        if response.status() != StatusCode::OK {
            return Err(Hold::Status);
        }
        let body = bounded_json(response, 128_000, Some(self.token))
            .await
            .ok_or(Hold::Status)?;
        (body.get("error").is_none()
            && body.get("errors").is_none()
            && body.get("@odata.nextLink").is_none()
            && body.get("nextPageToken").is_none())
        .then_some(body)
        .ok_or(Hold::Status)
    }

    async fn google_owner(&self) -> Option<()> {
        let calendar = self
            .read(
                self.runtime
                    .client
                    .get(self.url(&["calendars", "primary"])?),
            )
            .await?;
        (calendar["kind"] == "calendar#calendar" && calendar["id"] == self.event.organizer)
            .then_some(())
    }

    async fn google_free(&self) -> Option<()> {
        let event = &self.event;
        let guests = std::iter::once(event.organizer)
            .chain(event.attendees.iter().copied())
            .collect::<Vec<_>>();
        let request = json!({"timeMin":event.start,"timeMax":event.end,"timeZone":event.zone,
            "items":guests.iter().map(|address|json!({"id":address})).collect::<Vec<_>>()});
        let body = self
            .read(
                self.runtime
                    .client
                    .post(self.url(&["freeBusy"])?)
                    .json(&request),
            )
            .await?;
        let calendars = body["calendars"].as_object()?;
        if body["kind"] != "calendar#freeBusy"
            || !timestamp(&body["timeMin"], event.start)
            || !timestamp(&body["timeMax"], event.end)
            || calendars.len() != guests.len()
            || body
                .get("groups")
                .is_some_and(|groups| !groups.as_object().is_some_and(|g| g.is_empty()))
        {
            return None;
        }
        for address in guests {
            let result = calendars.get(address)?;
            if result.get("errors").is_some() || !result["busy"].as_array()?.is_empty() {
                return None;
            }
        }
        Some(())
    }

    fn body(&self) -> Value {
        let e = &self.event;
        json!({
            "id":e.google_id(),"summary":e.title,
            "start":{"dateTime":e.start,"timeZone":e.zone},
            "end":{"dateTime":e.end,"timeZone":e.zone},
            "attendees":e.attendees.iter().map(|email|json!({"email":email})).collect::<Vec<_>>(),
            "guestsCanInviteOthers":false,"guestsCanModify":false,"guestsCanSeeOtherGuests":false,
            "visibility":"private","transparency":"opaque",
            "extendedProperties":{"private":{"openemployeeAttempt":self.permit.id()}}
        })
    }

    async fn observe(&self) -> Option<Value> {
        if self.permit.connection().provider == calendar::GRAPH {
            self.graph_observe(None).await.ok()
        } else {
            self.google_observe(None).await.ok()
        }
    }

    fn check_version(
        &self,
        prior: Option<Previous<'_>>,
        body: &Value,
        mut proof: Value,
    ) -> Option<Value> {
        let version = Version::from_provider(&self.permit.connection().provider, body);
        if self.permit.effect().capability == calendar::CANCELLATION_STATUS {
            prior?;
            let state = match self.permit.connection().provider.as_str() {
                calendar::GOOGLE => match body["status"].as_str()? {
                    "confirmed" => MeetingState::Scheduled,
                    "cancelled" => MeetingState::Cancelled,
                    _ => return None,
                },
                calendar::GRAPH => match body["isCancelled"].as_bool()? {
                    true => MeetingState::Cancelled,
                    false => MeetingState::Scheduled,
                },
                _ => return None,
            };
            return CancellationStatus::record(&self.event, self.permit.id(), version?, state);
        }
        if self.permit.effect().capability == calendar::RESPONSES {
            // A reply can advance the version. It cannot replace the last
            // verified invitation, authorize a move, or change the guest set.
            let provider = self.permit.connection().provider.as_str();
            prior?;
            let mut responses = BTreeMap::new();
            for guest in body["attendees"].as_array()? {
                let (address, status) = match provider {
                    calendar::GOOGLE => (&guest["email"], &guest["responseStatus"]),
                    calendar::GRAPH if body["responseRequested"] == true => (
                        &guest["emailAddress"]["address"],
                        &guest["status"]["response"],
                    ),
                    _ => return None,
                };
                let reply = match (provider, status.as_str()?) {
                    (calendar::GOOGLE, "needsAction")
                    | (calendar::GRAPH, "none" | "notResponded") => Reply::Pending,
                    (calendar::GOOGLE, "tentative") | (calendar::GRAPH, "tentativelyAccepted") => {
                        Reply::Tentative
                    }
                    (_, "accepted") => Reply::Accepted,
                    (_, "declined") => Reply::Declined,
                    _ => return None,
                };
                if responses
                    .insert(address.as_str()?.to_owned(), reply)
                    .is_some()
                {
                    return None;
                }
            }
            return Snapshot::record(&self.event, self.permit.id(), version?, responses);
        }
        if let Some(expected) = prior {
            // Never accept even a benign change against a stale review.
            if version? != expected.version {
                return None;
            }
        } else if let Some(old) = self.event.previous
            && !old.changed(version?)
        {
            return None;
        }
        if let Some(version) = version {
            version.record(&mut proof);
        }
        Some(proof)
    }

    async fn google_observe(&self, prior: Option<Previous<'_>>) -> Result<Value, Hold> {
        let e = &self.event;
        let mut url = self
            .url(&["calendars", e.organizer, "events", &e.google_id()])
            .ok_or(Hold::Original)?;
        url.query_pairs_mut().append_pair("timeZone", e.zone);
        let body = self.read_record(self.runtime.client.get(url)).await?;
        let proof = self.google_evidence(prior, &body).ok_or(Hold::Original)?;
        self.check().await.ok_or(Hold::Authorization)?;
        Ok(proof)
    }

    fn google_evidence(&self, prior: Option<Previous<'_>>, v: &Value) -> Option<Value> {
        let e = &self.event;
        let marker = prior.map_or(self.permit.id(), |old| old.attempt);
        let start = prior.map_or(e.start, |old| old.start);
        let end = prior.map_or(e.end, |old| old.end);
        let id = e.google_id();
        if v["kind"] != "calendar#event"
            || v["id"] != id
            || (self.permit.effect().capability != calendar::CANCELLATION_STATUS
                && v["status"] != "confirmed")
            || v["summary"] != e.title
            || v["organizer"]["email"] != e.organizer
            || v["organizer"]["self"] != true
            || v["creator"]["email"] != e.organizer
            || v["creator"]["self"] != true
            // Google can supply a placeholder end even when there is no agreed end time.
            || v.get("endTimeUnspecified").is_some_and(|flag| flag != false)
            || v["extendedProperties"]["private"]["openemployeeAttempt"] != json!(marker)
            || v["visibility"] != "private"
            || v["guestsCanInviteOthers"] != false
            || v["guestsCanSeeOtherGuests"] != false
            || v["guestsCanModify"] == true
            || v.get("attendeesOmitted")
                .is_some_and(|value| value != false)
            || v["transparency"] == "transparent"
            || v.get("recurrence").is_some()
            || v.get("recurringEventId").is_some()
            || v.get("eventType").is_some_and(|kind| kind != "default")
            || ["description", "location"]
                .iter()
                .any(|key| v.get(*key).is_some_and(|x| x != ""))
        {
            return None;
        }
        for (key, expected) in [("start", start), ("end", end)] {
            if v[key]["timeZone"] != e.zone
                || v[key].get("date").is_some()
                || !timestamp(&v[key]["dateTime"], expected)
            {
                return None;
            }
        }
        let mut found = BTreeSet::new();
        for guest in v["attendees"].as_array()? {
            if guest.get("additionalGuests").is_some_and(|n| n != 0)
                || ["resource", "optional", "organizer", "self"]
                    .iter()
                    .any(|k| guest.get(*k).is_some_and(|val| val != false))
                || !found.insert(guest["email"].as_str()?)
            {
                return None;
            }
        }
        if found != e.attendees {
            return None;
        }
        self.check_version(prior, v, e.receipt(self.permit.id()))
    }

    async fn prepare(&self) -> Result<reqwest::RequestBuilder, Hold> {
        if self.permit.connection().provider == calendar::GRAPH {
            self.graph_owner().await.ok_or(Hold::Owner)?;
            self.graph_zone().await.ok_or(Hold::TimeZone)?;
            if let Some(old) = self.event.previous {
                self.graph_observe(Some(old))
                    .await
                    .map_err(|_| Hold::Original)?;
            }
            self.graph_free().await.ok_or(Hold::Availability)?;
            self.graph_request().ok_or(Hold::Owner)
        } else {
            self.google_owner().await.ok_or(Hold::Owner)?;
            if let Some(old) = self.event.previous {
                self.google_observe(Some(old))
                    .await
                    .map_err(|_| Hold::Original)?;
            }
            self.google_free().await.ok_or(Hold::Availability)?;
            self.google_request().ok_or(Hold::Owner)
        }
    }

    fn google_request(&self) -> Option<reqwest::RequestBuilder> {
        let e = &self.event;
        let mut url = self.url(&["calendars", e.organizer, "events"])?;
        let request = if let Some(old) = e.previous {
            url.path_segments_mut().ok()?.push(old.id);
            url.query_pairs_mut().append_pair("sendUpdates", "all");
            self.runtime
                .client
                .patch(url)
                .header(reqwest::header::IF_MATCH, old.version.etag)
                .json(&json!({
                    "start":{"dateTime":e.start,"timeZone":e.zone},
                    "end":{"dateTime":e.end,"timeZone":e.zone},
                    "extendedProperties":{"private":{"openemployeeAttempt":self.permit.id()}}
                }))
        } else {
            url.query_pairs_mut().append_pair("sendUpdates", "all");
            self.runtime.client.post(url).json(&self.body())
        };
        Some(request.bearer_auth(self.token))
    }

    fn too_late(&self) -> bool {
        let now = chrono::Utc::now();
        self.event.start <= now || self.event.previous.is_some_and(|old| old.start <= now)
    }
}

pub(in crate::execute) async fn observe_invitation(
    runtime: &Runtime,
    store: &Store,
    lease: &Lease,
    permit: &LivePermit,
    token: Option<&str>,
) -> ProviderResult {
    let Some(schedule) = Calendar::new(runtime, store, permit, Authority::Live(lease), token)
    else {
        return ProviderResult::NotDispatched;
    };
    let Some(old) = schedule.event.previous else {
        return ProviderResult::NotDispatched;
    };
    let observation = if permit.connection().provider == calendar::GRAPH {
        if schedule.graph_owner().await.is_none() {
            return ProviderResult::CalendarHeld(Hold::Owner);
        }
        schedule.graph_observe(Some(old)).await
    } else {
        if schedule.google_owner().await.is_none() {
            return ProviderResult::CalendarHeld(Hold::Owner);
        }
        schedule.google_observe(Some(old)).await
    };
    match observation {
        Ok(evidence) => ProviderResult::Verified { evidence },
        Err(_) if permit.effect().capability == calendar::RESPONSES => {
            ProviderResult::CalendarHeld(Hold::Replies)
        }
        Err(Hold::NotVisible) => ProviderResult::CalendarHeld(Hold::NotVisible),
        Err(Hold::Authorization) => ProviderResult::CalendarHeld(Hold::Authorization),
        Err(_) => ProviderResult::CalendarHeld(Hold::Status),
    }
}

pub(in crate::execute) async fn exchange(
    runtime: &Runtime,
    store: &Store,
    lease: &Lease,
    permit: &LivePermit,
    token: Option<&str>,
) -> ProviderResult {
    let Some(schedule) = Calendar::new(runtime, store, permit, Authority::Live(lease), token)
    else {
        return ProviderResult::NotDispatched;
    };
    let request = match schedule.prepare().await {
        Ok(request) => request,
        Err(reason) => return ProviderResult::CalendarHeld(reason),
    };
    if let Err(reason) = store.recheck_calendar_dispatch(lease, permit).await {
        return ProviderResult::CalendarHeld(reason);
    }
    if schedule.too_late() {
        return ProviderResult::CalendarHeld(Hold::TooLate);
    }
    // A duplicate ID, a lost response or a provider failure might follow a
    // successful write. Never resend an invitation; verify this attempt.
    if let Ok(response) = request.send().await
        && response.status().is_client_error()
        && response.status() != StatusCode::REQUEST_TIMEOUT
        && (response.status() != StatusCode::CONFLICT || schedule.event.previous.is_some())
    {
        return ProviderResult::CalendarHeld(match response.status() {
            StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT => Hold::Conflict,
            _ => Hold::Refusal,
        });
    }
    match schedule.observe().await {
        Some(evidence) => ProviderResult::Verified { evidence },
        None => ProviderResult::Uncertain,
    }
}

pub(in crate::execute) async fn reconcile(
    runtime: &Runtime,
    store: &Store,
    actor: &Human,
    permit: &LivePermit,
    token: Option<&str>,
) -> Option<Value> {
    Calendar::new(runtime, store, permit, Authority::Recovery(actor), token)?
        .observe()
        .await
}
