//! Native task IDs are global. Check the workspace and home List again
//! on every read. Neither a List membership nor a sharing link is a grant.
use super::{Lease, LivePermit, Runtime, Store, api_request, checked_endpoint, readback_body};
use openemployee_domain::{
    Effect,
    presets::jobs::{
        CLICKUP,
        clickup::{member, scope},
    },
    valid_id,
};
use serde_json::{Value, json};

struct Task<'a> {
    updated: i64,
    assignee: Option<i64>,
    estimate: Option<i64>,
    status: &'a str,
    editable: bool,
}

// v2 examples return both decimal strings and JSON integers for durations.
fn millis(v: &Value) -> Option<i64> {
    match v {
        Value::String(s) => s.parse::<i64>().ok().filter(|n| n.to_string() == *s),
        _ => v.as_i64(),
    }
    .filter(|n| *n > 0)
}

fn task<'a>(body: &'a Value, effect: &Effect) -> Option<Task<'a>> {
    let (workspace, list, id) = scope(&effect.target.resource)?;
    if body["id"] != id
        || body["team_id"] != workspace
        || body["list"]["id"] != list
        || body["list"]["access"] != true
        || body["custom_item_id"] != 0
        || body["archived"] != false
        || !body.get("date_closed")?.is_null()
        || !body.get("date_done")?.is_null()
        || !matches!(body["status"]["type"].as_str()?, "open" | "custom")
        || !body["locations"].as_array()?.is_empty()
        || !body["group_assignees"].as_array()?.is_empty()
        || body.get("err").is_some()
        || body.get("ECODE").is_some()
    {
        return None;
    }
    let assignee = match body["assignees"].as_array()?.as_slice() {
        [] => None,
        [person] => Some(person["id"].as_i64().filter(|id| member(*id))?),
        _ => return None,
    };
    let estimate = match body.get("time_estimate")? {
        Value::Null => None,
        number => Some(millis(number)?),
    };
    let updated = millis(body.get("date_updated")?)?;
    chrono::DateTime::from_timestamp_millis(updated)?;
    Some(Task {
        updated,
        assignee,
        estimate,
        status: body["status"]["id"].as_str().filter(|s| valid_id(s))?,
        editable: matches!(body["permission_level"].as_str(), Some("edit" | "create")),
    })
}

pub(super) fn can_change(body: &Value, effect: &Effect) -> bool {
    let Some(current) = task(body, effect) else {
        return false;
    };
    let args = &effect.arguments;
    if !current.editable
        || args.get("updated_ms").and_then(Value::as_i64) != Some(current.updated)
        || args.get("status_id").and_then(Value::as_str) != Some(current.status)
    {
        return false;
    }
    match effect.capability.as_str() {
        "project.task.assign" => {
            current.assignee.is_none()
                && current.estimate.is_some()
                && current.estimate == args.get("estimate_ms").and_then(Value::as_i64)
        }
        "project.task.estimate" => {
            current.assignee.is_some()
                && current.assignee == args.get("assignee").and_then(Value::as_i64)
                && args.get("previous_estimate_ms").and_then(Value::as_i64)
                    == Some(current.estimate.unwrap_or_default())
        }
        _ => false,
    }
}

impl Runtime {
    pub(super) async fn clickup_preflight(
        &self,
        store: &Store,
        lease: &Lease,
        permit: &LivePermit,
        token: Option<&str>,
        first: &Value,
    ) -> bool {
        let con = permit.connection();
        let effect = permit.effect();
        if !can_change(first, effect) {
            return false;
        }
        let Some((_, _, id)) = scope(&effect.target.resource) else {
            return false;
        };
        let Ok(mut url) = checked_endpoint(&con.endpoint) else {
            return false;
        };
        let Ok(mut segments) = url.path_segments_mut() else {
            return false;
        };
        segments.pop_if_empty().push("task").push(id);
        drop(segments);
        let mut members = url.clone();
        let Ok(mut segments) = members.path_segments_mut() else {
            return false;
        };
        segments.push("member");
        drop(segments);
        let lookup = |url| async move {
            store.recheck_job_dispatch(lease, permit).await.ok()?;
            let response = api_request(CLICKUP, self.client.get(url), token)
                .send()
                .await
                .ok()?;
            readback_body(CLICKUP, effect, response, token).await
        };
        let Some(access) = lookup(members).await else {
            return false;
        };
        let Some(people) = access["members"].as_array() else {
            return false;
        };
        if access.get("err").is_some()
            || access.get("ECODE").is_some()
            || people
                .iter()
                .filter(|p| p.get("id") == effect.arguments.get("assignee"))
                .count()
                != 1
        {
            return false;
        }
        // The membership request is a separate upstream round trip. Catch
        // moves and concurrent edits before the broker's final authority check.
        lookup(url)
            .await
            .is_some_and(|body| can_change(&body, effect))
    }
}

pub(super) fn proof(body: &Value, effect: &Effect) -> Option<Value> {
    let current = task(body, effect)?;
    let (workspace, list, id) = scope(&effect.target.resource)?;
    let mut evidence = json!({"workspace":workspace,"list":list,"id":id,"status_id":current.status,
        "updated_ms":current.updated,"assignee":current.assignee,"estimate_ms":current.estimate});
    if effect.capability == "project.task.read" {
        evidence["name"] = json!(body["name"].as_str()?.chars().take(512).collect::<String>());
        evidence["status"] = json!(
            body["status"]["status"]
                .as_str()?
                .chars()
                .take(120)
                .collect::<String>()
        );
        return Some(evidence);
    }
    let args = &effect.arguments;
    if current.updated <= args.get("updated_ms")?.as_i64()?
        || args.get("status_id")? != current.status
        || args.get("assignee")?.as_i64()? != current.assignee?
        || args.get("estimate_ms")?.as_i64()? != current.estimate?
    {
        return None;
    }
    Some(evidence)
}
