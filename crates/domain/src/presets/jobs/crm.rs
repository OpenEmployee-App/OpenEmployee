//! A portable sales duty maps onto fixed provider fields, never a generic
//! property map, object name or relationship traversal.
use super::{ArgType, HUBSPOT, Operation, SALESFORCE, positive_id, required};
use crate::{Effect, Grant, valid_id};
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::Value;

pub(super) fn operations(
    provider: &str,
    mut item: Operation,
    mut owner: Operation,
    mut date: Operation,
    mut handoff: Operation,
) -> Vec<Operation> {
    for (op, names) in [
        (&mut owner, ["owner", "previous_owner", "updated_at"]),
        (
            &mut date,
            ["close_date", "previous_close_date", "updated_at"],
        ),
        (&mut handoff, ["order", "handoff", "updated_at"]),
    ] {
        op.arguments = names
            .map(|name| (name.into(), required(ArgType::Text, &[])))
            .into();
    }
    // GET projections are also used at preflight and reconciliation. Ordinary
    // sales work must not depend on optional fulfillment fields being installed.
    for op in [&mut item, &mut owner, &mut date, &mut handoff] {
        let order = op.capability == "crm.order.handoff";
        if provider == SALESFORCE {
            let fields = if order {
                "Id,IsClosed,IsWon,LastModifiedDate,OpenEmployee_Signed_Order__c,OpenEmployee_Handoff__c"
            } else {
                "Id,OwnerId,CloseDate,IsClosed,IsWon,LastModifiedDate"
            };
            op.fixed_query.insert("fields".into(), fields.into());
        } else {
            let fields = if order {
                "hs_is_closed,hs_is_closed_won,openemployee_signed_order,openemployee_handoff"
            } else {
                "hubspot_owner_id,closedate,hs_is_closed,hs_is_closed_won"
            };
            op.fixed_query.insert("properties".into(), fields.into());
            op.fixed_query.insert("archived".into(), "false".into());
        }
    }
    vec![item, owner, date, handoff]
}

// The final three characters of an 18-character Salesforce ID encode which
// characters in each preceding group of five are uppercase.
fn salesforce_id(value: &str, prefix: &str) -> bool {
    const SUFFIX: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ012345";
    let bytes = value.as_bytes();
    value.len() == 18
        && value.starts_with(prefix)
        && bytes.iter().all(u8::is_ascii_alphanumeric)
        && bytes[..15]
            .chunks_exact(5)
            .zip(&bytes[15..])
            .all(|(group, check)| {
                let flags = group.iter().enumerate().fold(0, |bits, (i, c)| {
                    bits | (usize::from(c.is_ascii_uppercase()) << i)
                });
                SUFFIX[flags] == *check
            })
}

pub fn valid_owner(provider: &str, owner: &str) -> bool {
    match provider {
        SALESFORCE => salesforce_id(owner, "005"),
        HUBSPOT => positive_id(owner),
        _ => false,
    }
}

fn target(provider: &str, value: &str) -> bool {
    match provider {
        SALESFORCE => salesforce_id(value, "006"),
        HUBSPOT => positive_id(value),
        _ => false,
    }
}

pub fn date(value: &str) -> bool {
    value.len() == 10
        && !value.starts_with("0000")
        && NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok_and(|v| v.to_string() == value)
}

pub fn version(provider: &str, value: &str) -> Option<DateTime<Utc>> {
    let time = DateTime::parse_from_rfc3339(value).ok().or_else(|| {
        (provider == SALESFORCE)
            .then(|| DateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f%z").ok())?
    })?;
    Some(time.with_timezone(&Utc))
}

fn valid_argument(provider: &str, name: &str, value: &Value) -> bool {
    let Some(s) = value.as_str() else {
        return false;
    };
    match name {
        "owner" => valid_owner(provider, s),
        "previous_owner" => valid_owner(provider, s) || (provider == HUBSPOT && s == "unassigned"),
        "close_date" => date(s),
        "previous_close_date" => date(s) || (provider == HUBSPOT && s == "unset"),
        "updated_at" => version(provider, s).is_some(),
        "order" => valid_id(s) && s.strip_prefix("SO-").is_some_and(valid_id),
        "handoff" => valid_id(s) && s.strip_prefix("F-").is_some_and(valid_id),
        _ => false,
    }
}

pub fn binding_valid(provider: &str, grant: &Grant) -> bool {
    if !matches!(provider, SALESFORCE | HUBSPOT) {
        return true;
    }
    !grant.include_children
        && target(provider, &grant.resource)
        && (grant.capability != "crm.opportunity.assign" || grant.arguments.contains_key("owner"))
        && grant.arguments.iter().all(|(name, values)| {
            !values.is_empty() && values.iter().all(|v| valid_argument(provider, name, v))
        })
}

pub(super) fn effect_valid(provider: &str, effect: &Effect) -> bool {
    let args = &effect.arguments;
    target(provider, &effect.target.resource)
        && args.iter().all(|(k, v)| valid_argument(provider, k, v))
        && match effect.capability.as_str() {
            "crm.opportunity.assign" => args.get("owner") != args.get("previous_owner"),
            "crm.forecast.update" => args.get("close_date") != args.get("previous_close_date"),
            "crm.opportunity.read" | "crm.order.handoff" => true,
            _ => false,
        }
}
