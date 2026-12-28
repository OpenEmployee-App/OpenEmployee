//! A historical status flag is not proof that a complete result was stored.
use serde_json::{Value, json};

fn valid_entry(entry: &Value) -> bool {
    let text = |key: &str| entry[key].as_str().unwrap_or_default();
    let title = text("title");
    let detail = text("detail");
    let file = text("file");
    let note = text("recommendation");
    entry.as_object().is_some_and(|o| o.len() == 6)
        && matches!(
            text("severity"),
            "info" | "low" | "medium" | "high" | "critical"
        )
        && entry["line"]
            .as_u64()
            .is_some_and(|n| (1..=u64::from(u32::MAX)).contains(&n))
        && (3..=160).contains(&title.len())
        && title == title.trim()
        && file.len() <= 500
        && !file.chars().any(char::is_control)
        && file.split('/').all(|part| !matches!(part, "" | "." | ".."))
        && !detail.trim().is_empty()
        && detail.len() <= 1600
        && entry["recommendation"].is_string()
        && note.len() <= 1200
        && title
            .chars()
            .chain(detail.chars())
            .chain(note.chars())
            .all(|c| !c.is_control() || matches!(c, '\n' | '\t'))
}

pub(super) fn check_shape(review: &mut Value) {
    if review["state"] != "complete" {
        return;
    }
    let report = &review["report"];
    if !report.as_object().is_some_and(|object| object.len() == 2)
        || !report["summary"].as_str().is_some_and(|s| {
            s.len() <= 1200 && !s.trim().is_empty() && !s.chars().any(char::is_control)
        })
        || !report["findings"]
            .as_array()
            .is_some_and(|rows| rows.len() <= 20 && rows.iter().all(valid_entry))
    {
        review["state"] = json!("manual");
        review["reason"] = json!("response_incomplete");
        review["report"] = Value::Null;
    }
}
