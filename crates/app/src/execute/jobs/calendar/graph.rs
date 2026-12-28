//! Microsoft Graph v1.0. Recover unknown creates by the attempt's private
//! property, then independently verify a single event on the default calendar.
use super::{Calendar, Hold, Previous};
use chrono::{DateTime, FixedOffset, NaiveDateTime};
use openemployee_domain::presets::calendar;
use reqwest::RequestBuilder;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const PROPERTY: &str = "String {aebbbc54-e4f4-48a5-8b6d-114b8db725c9} Name OpenEmployeeAttempt";
const SELECT: &str = "id,changeKey,transactionId,subject,organizer,isOrganizer,start,end,originalStartTimeZone,originalEndTimeZone,attendees,isAllDay,isCancelled,isDraft,type,recurrence,hideAttendees,allowNewTimeProposals,sensitivity,showAs,isOnlineMeeting,responseRequested";
const PREFER: &str = r#"IdType="ImmutableId", outlook.timezone="UTC""#;

fn utc(instant: DateTime<FixedOffset>) -> Value {
    json!({"dateTime":instant.naive_utc().format("%Y-%m-%dT%H:%M:%S").to_string(),"timeZone":"UTC"})
}

fn matches_utc(returned: &Value, instant: DateTime<FixedOffset>) -> bool {
    returned["timeZone"] == "UTC"
        && returned["dateTime"]
            .as_str()
            .and_then(|s| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f").ok())
            == Some(instant.naive_utc())
}

impl Calendar<'_> {
    pub(super) async fn graph_owner(&self) -> Option<()> {
        let request = self
            .runtime
            .client
            .get(self.url(&["me", "calendar"])?)
            .query(&[("$select", "owner,isDefaultCalendar,canEdit")]);
        let value = self.read(request).await?;
        (value["owner"]["address"] == self.event.organizer
            && value["isDefaultCalendar"] == true
            && (calendar::observation(&self.permit.effect().capability)
                || value["canEdit"] == true))
            .then_some(())
    }

    pub(super) async fn graph_zone(&self) -> Option<()> {
        // UTC is the default Graph response zone. Other IANA names must
        // actually be configured on the mailbox server.
        if self.event.zone == "UTC" {
            return Some(());
        }
        let request = self.runtime.client.get(self.url(&[
            "me",
            "outlook",
            "supportedTimeZones(TimeZoneStandard=microsoft.graph.timeZoneStandard'Iana')",
        ])?);
        let supported = self.read(request).await?;
        supported["value"]
            .as_array()?
            .iter()
            .any(|row| row["alias"] == self.event.zone)
            .then_some(())
    }

    pub(super) async fn graph_free(&self) -> Option<()> {
        let e = &self.event;
        let participants = std::iter::once(e.organizer)
            .chain(e.attendees.iter().copied())
            .collect::<Vec<_>>();
        for group in participants.chunks(20) {
            let request = self
                .runtime
                .client
                .post(self.url(&["me", "calendar", "getSchedule"])?)
                .header("Prefer", PREFER)
                .json(
                    &json!({"schedules":group,"startTime":utc(e.start),"endTime":utc(e.end),
                    "availabilityViewInterval":(e.end-e.start).num_minutes().max(5)}),
                );
            let value = self.read(request).await?;
            let mut expected = group.iter().copied().collect::<BTreeSet<_>>();
            for calendar in value["value"].as_array()? {
                if !expected.remove(calendar["scheduleId"].as_str()?)
                    || calendar.get("error").is_some()
                    || calendar["availabilityView"] != "0"
                    || calendar["scheduleItems"]
                        .as_array()?
                        .iter()
                        .any(|v| v["status"] != "free")
                {
                    return None;
                }
            }
            if !expected.is_empty() {
                return None;
            }
        }
        Some(())
    }

    pub(super) fn graph_request(&self) -> Option<RequestBuilder> {
        let e = &self.event;
        let local = |time: DateTime<FixedOffset>| {
            json!({
                "dateTime":time.naive_local().format("%Y-%m-%dT%H:%M:%S").to_string(),"timeZone":e.zone
            })
        };
        if let Some(old) = e.previous {
            let url = self.url(&["me", "calendar", "events", old.id])?;
            return Some(
                self.runtime
                    .client
                    .patch(url)
                    .bearer_auth(self.token)
                    .header("Prefer", PREFER)
                    .header(reqwest::header::IF_MATCH, old.version.etag)
                    .json(&json!({
                        "start":local(e.start), "end":local(e.end),
                        "singleValueExtendedProperties":[{"id":PROPERTY,"value":self.permit.id()}]
                    })),
            );
        }
        let body = json!({
            "subject":e.title, "start":local(e.start),"end":local(e.end),
            "attendees":e.attendees.iter().map(|address|json!({"emailAddress":{"address":address},"type":"required"})).collect::<Vec<_>>(),
            "sensitivity":"private","showAs":"busy","hideAttendees":true,"allowNewTimeProposals":false,
            "isAllDay":false,"isOnlineMeeting":false,
            "transactionId":self.permit.id(),
            "singleValueExtendedProperties":[{"id":PROPERTY,"value":self.permit.id()}]
        });
        Some(
            self.runtime
                .client
                .post(self.url(&["me", "calendar", "events"])?)
                .bearer_auth(self.token)
                .header("Prefer", PREFER)
                .json(&body),
        )
    }

    async fn graph_created_id(&self) -> Option<String> {
        let attempt = self.permit.id();
        let filter = format!(
            "singleValueExtendedProperties/Any(ep: ep/id eq '{PROPERTY}' and ep/value eq '{attempt}')"
        );
        let find = self
            .runtime
            .client
            .get(self.url(&["me", "events"])?)
            .header("Prefer", PREFER)
            .query(&[
                ("$filter", filter.as_str()),
                ("$select", "id"),
                ("$top", "2"),
            ]);
        let matches = self.read(find).await?;
        let [row] = matches["value"].as_array()?.as_slice() else {
            return None;
        };
        Some(row["id"].as_str()?.to_owned())
    }

    pub(super) async fn graph_observe(&self, prior: Option<Previous<'_>>) -> Result<Value, Hold> {
        if prior.is_none() {
            self.graph_owner().await.ok_or(Hold::Owner)?;
        }
        let e = &self.event;
        let id = match e.previous {
            Some(old) => old.id.to_owned(),
            None => self.graph_created_id().await.ok_or(Hold::Original)?,
        };
        let receipt = e
            .graph_receipt(self.permit.id(), &id)
            .ok_or(Hold::Original)?;
        let expand = format!("singleValueExtendedProperties($filter=id eq '{PROPERTY}')");
        let request = self
            .runtime
            .client
            .get(
                self.url(&["me", "calendar", "events", &id])
                    .ok_or(Hold::Original)?,
            )
            .header("Prefer", PREFER)
            .query(&[("$select", SELECT), ("$expand", expand.as_str())]);
        let event = self.read_record(request).await?;
        let proof = self
            .graph_evidence(prior, &event, receipt)
            .ok_or(Hold::Original)?;
        self.check().await.ok_or(Hold::Authorization)?;
        Ok(proof)
    }

    fn graph_evidence(
        &self,
        prior: Option<Previous<'_>>,
        event: &Value,
        receipt: Value,
    ) -> Option<Value> {
        let e = &self.event;
        let expected_marker = prior.map_or(self.permit.id(), |old| old.attempt);
        let start = prior.map_or(e.start, |old| old.start);
        let end = prior.map_or(e.end, |old| old.end);
        let [marker] = event["singleValueExtendedProperties"]
            .as_array()?
            .as_slice()
        else {
            return None;
        };
        if event["id"] != receipt["event_id"]
            || event["transactionId"] != receipt["transaction_id"]
            || marker["id"] != PROPERTY
            || marker["value"] != json!(expected_marker)
            || event["subject"] != e.title
            || event["organizer"]["emailAddress"]["address"] != e.organizer
            || event["isOrganizer"] != true
            // An organizer's draft can already show edits that have not been sent.
            || event["isDraft"] != false
            || (self.permit.effect().capability != calendar::CANCELLATION_STATUS
                && event["isCancelled"] != false)
            || event["isAllDay"] != false
            || event["isOnlineMeeting"] != false
            || event["type"] != "singleInstance"
            || !event["recurrence"].is_null()
            || event["hideAttendees"] != true
            || event["allowNewTimeProposals"] != false
            || event["sensitivity"] != "private"
            || event["showAs"] != "busy"
            || event["originalStartTimeZone"] != e.zone
            || event["originalEndTimeZone"] != e.zone
            || !matches_utc(&event["start"], start)
            || !matches_utc(&event["end"], end)
            || event.get("attendees@odata.nextLink").is_some()
            || event
                .get("singleValueExtendedProperties@odata.nextLink")
                .is_some()
        {
            return None;
        }
        let mut guests = BTreeSet::new();
        for person in event["attendees"].as_array()? {
            if person["type"] != "required"
                || !guests.insert(person["emailAddress"]["address"].as_str()?)
            {
                return None;
            }
        }
        if guests != e.attendees {
            return None;
        }
        self.check_version(prior, event, receipt)
    }
}
