use chrono::DateTime;
use openemployee_domain::Effect;
use serde_json::{Value, json};

fn issue(body: &Value, target: &str) -> Option<Value> {
    let (project, iid) = target.split_once('/')?;
    if body.get("error").is_some()
        || body.get("errors").is_some()
        || body["project_id"].as_u64()?.to_string() != project
        || body["iid"].as_u64()?.to_string() != iid
        || body["id"].as_u64()? == 0
        || body["issue_type"] != "issue"
        || !matches!(body["state"].as_str()?, "opened" | "closed")
        || !body["confidential"].is_boolean()
        || body.get("moved_to_id").is_some_and(|v| !v.is_null())
    {
        return None;
    }
    DateTime::parse_from_rfc3339(body["updated_at"].as_str()?).ok()?;
    let assignees = body["assignees"]
        .as_array()?
        .iter()
        .map(|person| {
            let id = person["id"].as_u64()?;
            (id > 0).then_some(json!({"id":id}))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(
        json!({"id":body["id"],"project_id":body["project_id"],"iid":body["iid"],
        "assignees":assignees,"updated_at":body["updated_at"]}),
    )
}

fn assignable(body: &Value, effect: &Effect) -> bool {
    body["state"] == "opened"
        && body["confidential"] == false
        && body.get("id") == effect.arguments.get("issue_id")
}

pub(super) fn can_assign(body: &Value, effect: &Effect) -> bool {
    issue(body, &effect.target.resource).is_some()
        && assignable(body, effect)
        && body["assignees"].as_array().is_some_and(Vec::is_empty)
        && body.get("updated_at") == effect.arguments.get("updated_at")
}

pub(super) fn proof(body: &Value, effect: &Effect) -> Option<Value> {
    let mut receipt = issue(body, &effect.target.resource)?;
    if effect.capability == "development.issue.read" {
        receipt["title"] = json!(
            body["title"]
                .as_str()?
                .chars()
                .take(512)
                .collect::<String>()
        );
        receipt["state"] = body["state"].clone();
        receipt["confidential"] = body["confidential"].clone();
    } else {
        let before =
            DateTime::parse_from_rfc3339(effect.arguments.get("updated_at")?.as_str()?).ok()?;
        let after = DateTime::parse_from_rfc3339(body["updated_at"].as_str()?).ok()?;
        if !assignable(body, effect) || body["assignees"].as_array()?.len() != 1 || after <= before
        {
            return None;
        }
    }
    Some(receipt)
}
