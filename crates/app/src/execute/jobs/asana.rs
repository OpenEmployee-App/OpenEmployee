use chrono::DateTime;
use openemployee_domain::{Effect, presets::jobs::positive_id};
use serde_json::{Value, json};

fn task<'a>(body: &'a Value, id: &str) -> Option<&'a Value> {
    let task = body.get("data")?;
    if body.get("errors").is_some()
        || task["gid"] != id
        || task["resource_type"] != "task"
        || !task["completed"].is_boolean()
        || !task["resource_subtype"]
            .as_str()
            .is_some_and(openemployee_domain::valid_id)
    {
        return None;
    }
    DateTime::parse_from_rfc3339(task["modified_at"].as_str()?).ok()?;
    let owner = task.get("assignee")?;
    if !owner.is_null() && !owner["gid"].as_str().is_some_and(positive_id) {
        return None;
    }
    Some(task)
}

fn assignable(task: &Value) -> bool {
    task["resource_subtype"] == "default_task" && task["completed"] == false
}

pub(super) fn can_assign(body: &Value, effect: &Effect) -> bool {
    task(body, &effect.target.resource).is_some_and(|t| {
        assignable(t)
            && t["assignee"].is_null()
            && t["modified_at"] == effect.arguments["modified_at"]
    })
}

pub(super) fn proof(body: &Value, effect: &Effect) -> Option<Value> {
    let t = task(body, &effect.target.resource)?;
    let owner = if t["assignee"].is_null() {
        Value::Null
    } else {
        json!({"gid":t["assignee"]["gid"]})
    };
    let mut receipt = json!({"gid":t["gid"],"modified_at":t["modified_at"],"assignee":owner});
    if effect.capability == "project.task.read" {
        receipt["name"] = json!(t["name"].as_str()?.chars().take(512).collect::<String>());
        receipt["completed"] = t["completed"].clone();
        receipt["resource_subtype"] = t["resource_subtype"].clone();
    } else {
        let before =
            DateTime::parse_from_rfc3339(effect.arguments.get("modified_at")?.as_str()?).ok()?;
        let after = DateTime::parse_from_rfc3339(t["modified_at"].as_str()?).ok()?;
        if !assignable(t) || after <= before {
            return None;
        }
    }
    Some(json!({"data":receipt}))
}
