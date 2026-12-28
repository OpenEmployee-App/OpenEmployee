//! Only the fields bound by these operations reach the worker. A change
//! cannot be verified by replaying the response from the original PATCH.
use chrono::{DateTime, NaiveTime, Utc};
use openemployee_domain::{
    Effect,
    presets::jobs::{
        HUBSPOT, SALESFORCE,
        crm::{date, valid_owner, version},
    },
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(in crate::execute) fn patch(
    provider: &str,
    effect: &Effect,
    request: reqwest::RequestBuilder,
    mut body: BTreeMap<String, Value>,
) -> Option<reqwest::RequestBuilder> {
    let request = match provider {
        SALESFORCE => {
            let observed = version(provider, effect.arguments.get("updated_at")?.as_str()?)?;
            request.header(
                reqwest::header::IF_UNMODIFIED_SINCE,
                observed.format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
            )
        }
        HUBSPOT => {
            if effect.capability == "crm.forecast.update" {
                let field = body.get_mut("properties")?.get_mut("closedate")?;
                *field = json!(format!("{}T00:00:00.000Z", field.as_str()?));
            }
            request
        }
        _ => return None,
    };
    Some(request.json(&body))
}

struct State<'a> {
    stamp: &'a str,
    time: DateTime<Utc>,
    closed: bool,
    won: bool,
    fields: &'a Value,
}

fn flag(v: &Value) -> Option<bool> {
    match v.as_str()? {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn state<'a>(provider: &str, body: &'a Value, id: &str) -> Option<State<'a>> {
    if body.get("errors").is_some() || body.get("errorCode").is_some() || body["status"] == "error"
    {
        return None;
    }
    let (stamp, closed, won, fields) = match provider {
        SALESFORCE if body["Id"] == id && body["attributes"]["type"] == "Opportunity" => (
            body["LastModifiedDate"].as_str()?,
            body["IsClosed"].as_bool()?,
            body["IsWon"].as_bool()?,
            body,
        ),
        HUBSPOT if body["id"] == id && body["archived"] == false => {
            let fields = body.get("properties")?;
            if fields
                .get("hs_object_id")
                .is_some_and(|object_id| object_id != id)
            {
                return None;
            }
            (
                body["updatedAt"].as_str()?,
                flag(&fields["hs_is_closed"])?,
                flag(&fields["hs_is_closed_won"])?,
                fields,
            )
        }
        _ => return None,
    };
    if won && !closed {
        return None;
    }
    Some(State {
        stamp,
        time: version(provider, stamp)?,
        closed,
        won,
        fields,
    })
}

fn owner<'a>(provider: &str, fields: &'a Value) -> Option<&'a str> {
    let id = match provider {
        SALESFORCE => fields.get("OwnerId")?,
        HUBSPOT => fields.get("hubspot_owner_id")?,
        _ => return None,
    };
    if provider == HUBSPOT && (id.is_null() || id == "") {
        return Some("unassigned");
    }
    id.as_str().filter(|s| valid_owner(provider, s))
}

// HubSpot stores a timestamp. Only date-only values at midnight UTC may be
// changed via this duty; never silently destroy a specified time of day.
fn forecast(provider: &str, fields: &Value) -> Option<(String, bool)> {
    match provider {
        SALESFORCE => Some((
            fields["CloseDate"].as_str().filter(|s| date(s))?.into(),
            true,
        )),
        HUBSPOT => {
            let current = fields.get("closedate")?;
            if current.is_null() || current == "" {
                return Some(("unset".into(), true));
            }
            let time = version(provider, current.as_str()?)?;
            Some((time.date_naive().to_string(), time.time() == NaiveTime::MIN))
        }
        _ => None,
    }
}

fn ticket<'a>(provider: &str, record: &State<'a>, effect: &Effect) -> Option<&'a Value> {
    let (order, handoff) = match provider {
        SALESFORCE => ("OpenEmployee_Signed_Order__c", "OpenEmployee_Handoff__c"),
        HUBSPOT => ("openemployee_signed_order", "openemployee_handoff"),
        _ => return None,
    };
    if !record.closed
        || !record.won
        || record.fields.get(order)? != effect.arguments.get("order")?
    {
        return None;
    }
    record.fields.get(handoff)
}

pub(super) fn can_change(provider: &str, body: &Value, effect: &Effect) -> bool {
    let Some(current) = state(provider, body, &effect.target.resource) else {
        return false;
    };
    if effect.arguments.get("updated_at").and_then(Value::as_str) != Some(current.stamp) {
        return false;
    }
    match effect.capability.as_str() {
        "crm.opportunity.assign" if !current.closed => owner(provider, current.fields)
            .is_some_and(|id| effect.arguments["previous_owner"] == id),
        "crm.forecast.update" if !current.closed => {
            forecast(provider, current.fields).is_some_and(|(day, editable)| {
                editable && effect.arguments["previous_close_date"] == day
            })
        }
        "crm.order.handoff" => {
            ticket(provider, &current, effect).is_some_and(|t| t.is_null() || t == "")
        }
        _ => false,
    }
}

pub(super) fn proof(provider: &str, body: &Value, effect: &Effect) -> Option<Value> {
    let id = &effect.target.resource;
    let current = state(provider, body, id)?;
    let mut receipt = json!({"id":id,"updated_at":current.stamp});
    if effect.capability == "crm.opportunity.read" {
        let (day, editable) = forecast(provider, current.fields)?;
        receipt["closed"] = json!(current.closed);
        receipt["won"] = json!(current.won);
        receipt["owner"] = json!(owner(provider, current.fields)?);
        receipt["close_date"] = json!(day);
        receipt["date_only"] = json!(editable);
        return Some(receipt);
    }
    if current.time <= version(provider, effect.arguments.get("updated_at")?.as_str()?)? {
        return None;
    }
    let (key, value) = match effect.capability.as_str() {
        "crm.opportunity.assign" if !current.closed => {
            ("owner", json!(owner(provider, current.fields)?))
        }
        "crm.forecast.update" if !current.closed => {
            let (day, editable) = forecast(provider, current.fields)?;
            if !editable {
                return None;
            }
            ("close_date", json!(day))
        }
        "crm.order.handoff" => {
            let value = ticket(provider, &current, effect)?;
            receipt["order"] = effect.arguments.get("order")?.clone();
            ("handoff", value.clone())
        }
        _ => return None,
    };
    if &value != effect.arguments.get(key)? {
        return None;
    }
    receipt[key] = value;
    Some(receipt)
}
