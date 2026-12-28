use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Error, valid_id};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectionMode {
    #[default]
    ReportOnly,
    Flag,
    Redact,
    Block,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRule {
    pub id: String,
    pub source: String,
    pub literal: String,
    #[serde(default)]
    pub mode: DetectionMode,
}

#[derive(Debug, Clone, Serialize)]
pub struct Detection {
    pub source: String,
    pub rule: String,
    pub mode: DetectionMode,
}

impl SourceRule {
    pub fn validate(&self) -> Result<(), Error> {
        if !valid_id(&self.id)
            || !valid_id(&self.source)
            || self.literal.trim().is_empty()
            || self.literal.len() > 256
            || self.literal.chars().any(char::is_control)
        {
            return Err(Error::Invalid("source detection rule"));
        }
        Ok(())
    }
}

fn has_literal(value: &Value, needle: &str) -> bool {
    match value {
        Value::String(text) => text.contains(needle),
        Value::Array(items) => items.iter().any(|v| has_literal(v, needle)),
        Value::Object(entries) => entries.values().any(|v| has_literal(v, needle)),
        _ => false,
    }
}

fn redact_text(text: &mut String, literals: &[&str]) {
    let mut out = String::new();
    let mut covered = 0;
    // Check starts inside earlier matches too: overlapping literals can
    // extend the hidden span. Never search the replacement itself.
    for (start, _) in text.char_indices() {
        for &literal in literals {
            let end = start + literal.len();
            if end <= covered || literal.is_empty() || !text[start..].starts_with(literal) {
                continue;
            }
            if start >= covered {
                out.push_str(&text[covered..start]);
                out.push_str("[redacted]");
            }
            covered = end;
        }
    }
    if covered != 0 {
        out.push_str(&text[covered..]);
        *text = out;
    }
}

fn redact(value: &mut Value, literals: &[&str]) {
    match value {
        Value::String(text) => redact_text(text, literals),
        Value::Array(items) => items.iter_mut().for_each(|v| redact(v, literals)),
        Value::Object(entries) => entries.values_mut().for_each(|v| redact(v, literals)),
        _ => (),
    }
}

/// Evidence is classified before redaction so one rule cannot hide a match
/// from another. The caller pauses if a blocked source is required.
pub fn filter(
    value: &mut Value,
    source: &str,
    rules: &[SourceRule],
    detections: &mut Vec<Detection>,
) -> bool {
    filter_sources(value, &[source], rules, detections)
}

pub fn filter_sources(
    value: &mut Value,
    sources: &[&str],
    rules: &[SourceRule],
    detections: &mut Vec<Detection>,
) -> bool {
    let hits: Vec<_> = rules
        .iter()
        .filter(|r| sources.contains(&r.source.as_str()) && has_literal(value, &r.literal))
        .collect();
    let blocked = hits.iter().any(|r| r.mode == DetectionMode::Block);
    let mut literals = Vec::new();
    for hit in hits {
        detections.push(Detection {
            source: hit.source.clone(),
            rule: hit.id.clone(),
            mode: hit.mode,
        });
        if !blocked && hit.mode == DetectionMode::Redact {
            literals.push(hit.literal.as_str());
        }
    }
    if !literals.is_empty() {
        redact(value, &literals);
    }
    !blocked
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rule(id: &str, source: &str, literal: &str, mode: DetectionMode) -> SourceRule {
        SourceRule {
            id: id.into(),
            source: source.into(),
            literal: literal.into(),
            mode,
        }
    }

    #[test]
    fn overlapping_redactions_cover_the_original_text_in_any_order() {
        use DetectionMode::Redact;
        let mut rules = [
            rule("short", "request", "ref", Redact),
            rule("full", "mail", "ref-987", Redact),
            rule("suffix", "mail", "87-X", Redact),
            rule("other", "file", "public", Redact),
        ];
        for _ in 0..rules.len() {
            let mut value = json!({"ref": ["public ref-987-X!", null, 9, {"text":"ref-987"}]});
            let mut hits = vec![];
            assert!(filter_sources(
                &mut value,
                &["request", "mail"],
                &rules,
                &mut hits
            ));
            assert_eq!(
                value,
                json!({"ref": ["public [redacted]!", null, 9, {"text":"[redacted]"}]})
            );
            assert_eq!(hits.len(), 3);
            rules.rotate_left(1);
        }
    }

    #[test]
    fn self_overlap_and_adjacent_utf8_matches_do_not_rewrite_markers() {
        use DetectionMode::Redact;
        let rules = [
            rule("repeat", "mail", "\u{e9}\u{e9}", Redact),
            rule("marker", "mail", "redacted", Redact),
        ];
        let mut value = json!("\u{e9}\u{e9}\u{e9}redacted!");
        assert!(filter(&mut value, "mail", &rules, &mut vec![]));
        assert_eq!(value, "[redacted][redacted]!");
    }

    #[test]
    fn blocks_and_reports_use_the_original_even_when_a_shorter_rule_matches() {
        let rules = [
            rule("first", "mail", "ref", DetectionMode::Redact),
            rule("seen", "mail", "ref-9", DetectionMode::ReportOnly),
            rule("deny", "mail", "ref-987", DetectionMode::Block),
        ];
        let mut value = json!("ref-987");
        let mut hits = vec![];
        assert!(!filter(&mut value, "mail", &rules, &mut hits));
        assert_eq!(value, "ref-987");
        assert_eq!(
            hits.iter().map(|h| h.rule.as_str()).collect::<Vec<_>>(),
            ["first", "seen", "deny"]
        );
        assert!(filter(&mut value, "mail", &rules[..2], &mut vec![]));
        assert_eq!(value, "[redacted]-987");
    }
}
