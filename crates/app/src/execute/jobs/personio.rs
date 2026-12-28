use chrono::{DateTime, NaiveDate};
use openemployee_domain::Effect;
use serde_json::{Value, json};

fn profile(record: &Value, id: &str) -> Option<Value> {
    if record.get("error").is_some()
        || record.get("errors").is_some()
        || record["id"] != id
        || !matches!(
            record["status"].as_str()?,
            "ACTIVE" | "INACTIVE" | "UNSPECIFIED"
        )
    {
        return None;
    }
    DateTime::parse_from_rfc3339(record["updated_at"].as_str()?).ok()?;
    // A masked field is not an explicitly empty preferred name.
    let preferred = record.get("preferred_name")?;
    if !preferred.is_null() && !preferred.as_str().is_some_and(|s| s.len() <= 240) {
        return None;
    }
    Some(
        json!({"id":id,"status":record["status"],"updated_at":record["updated_at"],
        "preferred_name":preferred}),
    )
}

pub(super) fn can_update(record: &Value, effect: &Effect) -> bool {
    profile(record, &effect.target.resource).is_some_and(|p| {
        p["status"] == "ACTIVE"
            && p["updated_at"] == effect.arguments["updated_at"]
            && p["preferred_name"] != effect.arguments["preferred_name"]
    })
}

pub(super) fn proof(body: &Value, effect: &Effect) -> Option<Value> {
    let id = &effect.target.resource;
    match effect.capability.as_str() {
        "hr.employment.read" => {
            let (person, employment) = id.split_once('/')?;
            if body.get("error").is_some()
                || body.get("errors").is_some()
                || body["person"]["id"] != person
                || body["id"] != employment
                || !matches!(
                    body["status"].as_str()?,
                    "ACTIVE" | "INACTIVE" | "ONBOARDING" | "LEAVE" | "UNSPECIFIED"
                )
            {
                return None;
            }
            let date = body["employment_start_date"].as_str()?;
            NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
            DateTime::parse_from_rfc3339(body["updated_at"].as_str()?).ok()?;
            Some(
                json!({"id":employment,"person":{"id":person},"status":body["status"],
                "employment_start_date":date,"updated_at":body["updated_at"]}),
            )
        }
        "hr.profile.read" => profile(body, id),
        "hr.profile.preferred_name" => {
            let p = profile(body, id)?;
            let before =
                DateTime::parse_from_rfc3339(effect.arguments.get("updated_at")?.as_str()?).ok()?;
            let after = DateTime::parse_from_rfc3339(p["updated_at"].as_str()?).ok()?;
            (p["status"] == "ACTIVE" && after > before).then_some(p)
        }
        _ => None,
    }
}
