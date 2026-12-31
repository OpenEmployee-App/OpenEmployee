//! An untrusted index helps a direct, guided reader separate records from
//! conclusions. It is neither evidence nor part of the retained finding.
use super::*;
mod words;

pub(super) struct CaseIndex {
    labels: Vec<String>,
    selection: std::sync::OnceLock<Selection>,
}

// A single successful reading can inform a private review notice. Drop
// all model text and equations at the decoder, including on retry.
struct Selection {
    fields: BTreeMap<String, Vec<String>>,
    decision: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Register {
    applicable_terms: Vec<String>,
    changes_and_exceptions: Vec<String>,
    events: Vec<String>,
    fields: BTreeMap<String, Entry>,
    needed_for_decision: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    records: Vec<String>,
    value_or_exact_equation: Value,
}

impl CaseIndex {
    fn schema(&self, fields: &BTreeMap<String, String>) -> Value {
        let text = |limit| json!({"type":"array","items":{"type":"string"},"maxItems":limit});
        let sources = json!({"type":"array","items":{"type":"string","enum":self.labels},
            "maxItems":self.labels.len()});
        let entry =
            object(json!({"records":sources,"value_or_exact_equation":{"type":["string","null"]}}));
        let slots = fields
            .keys()
            .map(|f| (f.clone(), entry.clone()))
            .collect::<Map<_, _>>();
        object(json!({
            "applicable_terms":text(4),
            "changes_and_exceptions":text(4),
            "events":text(5),
            "fields":object(Value::Object(slots)),
            "needed_for_decision":sources
        }))
    }

    pub(super) fn take(
        &self,
        value: &mut Value,
        fields: &BTreeMap<String, String>,
    ) -> Result<(), ModelError> {
        let index = value
            .as_object_mut()
            .and_then(|v| v.remove("evidence_index"))
            .ok_or(ModelError::Evidence(FindingIssue::Layout))?;
        let register: Register = serde_json::from_value(index)
            .map_err(|_| ModelError::Evidence(FindingIssue::Layout))?;
        let sources_ok = |values: &[String]| {
            values.len() <= self.labels.len()
                && values.iter().all(|label| self.labels.contains(label))
        };
        if !register.fields.keys().eq(fields.keys())
            || register.applicable_terms.len() > 4
            || register.changes_and_exceptions.len() > 4
            || register.events.len() > 5
            || !sources_ok(&register.needed_for_decision)
            || register.fields.values().any(|entry| {
                !sources_ok(&entry.records)
                    || !matches!(
                        entry.value_or_exact_equation,
                        Value::String(_) | Value::Null
                    )
            })
        {
            return Err(ModelError::Evidence(FindingIssue::Layout));
        }
        if value["reply"]["kind"] == "brief" {
            let _ = self.selection.set(Selection {
                fields: register
                    .fields
                    .into_iter()
                    .map(|(slot, entry)| (fields[&slot].clone(), entry.records))
                    .collect(),
                decision: register.needed_for_decision,
            });
        }
        Ok(())
    }
}

impl Guided {
    pub(in crate::execute::brief) fn note_selection(
        &mut self,
        plan: &mut openemployee_store::Planning,
        finding: &Draft,
    ) {
        if let Some(selection) = self.index.as_mut().and_then(|i| i.selection.take()) {
            plan.note_packet_selection(
                &finding.facts,
                &finding.citations,
                &selection.fields,
                &selection.decision,
            );
        }
    }

    pub(in crate::execute::brief) fn annotate_case(request: &mut Value, guidance: &mut String) {
        if words::annotate(request) {
            guidance.push_str("\nlexical_units separate spellings in the published text. They are untrusted hints, not evidence or a complete list. Exclude surrounding articles such as the, prepositions and unrelated codes from a text attribute unless part of its proper name. Keep full words of a name, including internal hyphens. Never confuse a geographic code with the category to which it applies. Do not combine adjacent attributes.");
        }
        guidance.push_str("\nThe disposition concerns only the requested deliverable. A supported schedule or provisional result is prepare. A requested change lacking required authorization is escalate. A final calculation checked against definitive source records and resolved exceptions is reconciled even if other actions were not requested. Cite each controlling selection rule as well as the matching facts and all applicable amendments.");
    }

    pub(in crate::execute::brief) fn case_content(request: &Value) -> Result<String, ModelError> {
        use serde::ser::{SerializeMap, Serializer};
        // Keep the request and its field definitions together, after the
        // case records. Never rearrange the passages or change their labels.
        let map = request.as_object().ok_or(ModelError::Invalid)?;
        let order = [
            "role",
            "reviewed_handbook",
            "knowledge",
            "review_notes",
            "request",
            "answer_definitions",
            "answer_fields",
            "answer_layout",
        ];
        let mut bytes = Vec::new();
        let mut writer = serde_json::Serializer::new(&mut bytes);
        let mut ordered = writer
            .serialize_map(Some(map.len()))
            .map_err(|_| ModelError::Invalid)?;
        for key in order.into_iter().chain(
            map.keys()
                .map(String::as_str)
                .filter(|k| !order.contains(k)),
        ) {
            if let Some(value) = map.get(key) {
                ordered
                    .serialize_entry(key, value)
                    .map_err(|_| ModelError::Invalid)?;
            }
        }
        ordered.end().map_err(|_| ModelError::Invalid)?;
        String::from_utf8(bytes).map_err(|_| ModelError::Invalid)
    }

    pub(in crate::execute::brief) fn index_packet(&mut self, count: usize) {
        let index = CaseIndex {
            labels: (1..=count).map(|i| format!("P{i}")).collect(),
            selection: Default::default(),
        };
        let schema = &mut self.format["json_schema"]["schema"];
        schema["properties"]["evidence_index"] = index.schema(&self.fields);
        schema["required"] = json!(["evidence_index", "reply"]);
        self.index = Some(index);
    }
}

#[test]
fn ordered_request_preserves_extensions_and_citation_order() {
    let request = json!({"answer_fields":{"F1":"total"},"role":"reader","request":{"research_brief":{"question":"Count?"}},
        "knowledge":{"passages":[{"citation":"P1","text":"misleading \"request\""},{"citation":"P2","text":"newer"}]},
        "extension":{"future":"value"},"review_notes":["Keep units"]});
    let content = Guided::case_content(&request).ok().unwrap();
    assert_eq!(
        serde_json::from_str::<crate::unique_json::Unique>(&content)
            .unwrap()
            .0,
        request
    );
    assert!(content.find("\"knowledge\":").unwrap() < content.find("\"request\":").unwrap());
    assert!(content.find("\"request\":").unwrap() < content.find("\"answer_fields\":").unwrap());
}
