//! A provider may cache its response schema separately. Only numbered slots,
//! supported scalar kinds and this call's anonymous citation labels go in it.
use super::*;
use serde_json::Map;
mod index;

pub(in crate::execute) struct Guided {
    pub(in crate::execute) format: Value,
    fields: BTreeMap<String, String>,
    checked: BTreeMap<String, String>,
    index: Option<index::CaseIndex>,
}

fn object(properties: Value) -> Value {
    let required: Vec<_> = properties.as_object().unwrap().keys().collect();
    json!({"type":"object","additionalProperties":false,"properties":properties,"required":required})
}

fn tag(kind: &str) -> Value {
    json!({"type":"string","enum":[kind]})
}

fn lookup(request: Value) -> Value {
    object(json!({"kind":tag("research"),"request":object(request)}))
}

fn scalar(spec: &Value) -> Result<Value, ModelError> {
    Ok(match spec["kind"].as_str() {
        Some("text" | "record_id" | "date" | "time") => json!({"type":["string","null"]}),
        Some("integer") => json!({"type":["integer","null"]}),
        Some("number") => json!({"type":["number","null"]}),
        Some("boolean") => json!({"type":["boolean","null"]}),
        None => json!({"type":["string","number","boolean","null"]}),
        _ => return Err(ModelError::Invalid),
    })
}

impl Guided {
    pub(super) fn new(
        request: &mut Value,
        purpose: &BriefPurpose,
        lookups: &Lookups,
        count: usize,
    ) -> Result<Self, ModelError> {
        let brief = &request["request"]["research_brief"];
        let mut fields = BTreeMap::new();
        let mut checked = BTreeMap::new();
        let mut definitions = Map::new();
        let mut facts = Map::new();
        let mut values = Map::new();
        let labels: Vec<_> = (1..=count).map(|i| format!("P{i}")).collect();
        let label = json!({"type":"string","enum":labels});
        let finding = &request["answer_layout"]["finding"];
        for (n, name) in brief["fields"]
            .as_array()
            .ok_or(ModelError::Invalid)?
            .iter()
            .enumerate()
        {
            let name = name.as_str().ok_or(ModelError::Invalid)?;
            let slot = format!("F{}", n + 1);
            let spec = &brief["field_specs"][name];
            fields.insert(slot.clone(), name.to_owned());
            // Keep the business meaning next to its answer slot, never in
            // the reusable provider schema or the system instructions.
            if let Some(description) = spec["description"].as_str() {
                definitions.insert(slot.clone(), json!({"field":name, "meaning":description}));
            }
            facts.insert(slot.clone(), scalar(spec)?);
            values.insert(slot.clone(), finding["facts"][name].clone());
            if let Some(rule) = spec["support"].as_str() {
                let options = match rule {
                    "calculation" => vec![json!("calculation"), Value::Null],
                    "source_number" | "verbatim" => labels
                        .iter()
                        .map(|v| json!(v))
                        .chain([Value::Null])
                        .collect(),
                    _ => return Err(ModelError::Invalid),
                };
                let slot = format!("S{}", n + 1);
                checked.insert(slot.clone(), name.to_owned());
                facts.insert(
                    slot.clone(),
                    json!({"type":["string","null"],"enum":options}),
                );
                values.insert(slot, finding["support"][name].clone());
            }
        }
        let mut choices = Vec::new();
        if lookups.review {
            choices.push(lookup(json!({"action":tag("review_set")})));
        }
        if lookups.search {
            let mut search = json!({"action":tag("search"),"query":{"type":"string"}});
            if lookups.passages {
                search["keep"] = json!({"type":"array","items":label,"maxItems":count.min(3)});
            }
            choices.push(lookup(search));
        }
        if lookups.expand {
            choices.push(lookup(json!({"action":tag("expand"),"citation":label})));
        }
        if lookups.passages {
            let decisions: &[&str] = match purpose {
                BriefPurpose::Unspecified => &["prepare", "escalate", "reconciled"],
                BriefPurpose::Draft {} => &["prepare", "escalate"],
                BriefPurpose::Reconcile { .. } => &["reconciled", "escalate"],
            };
            facts.insert("kind".into(), tag("brief"));
            facts.insert("decision".into(), json!({"type":"string","enum":decisions}));
            facts.insert(
                "citations".into(),
                json!({"type":"array","items":label,"minItems":1,"maxItems":count}),
            );
            choices.push(object(Value::Object(facts)));
        }
        choices.push(object(json!({"kind":tag("hold")})));
        let schema = object(json!({"reply":{"anyOf":choices}}));
        let format = json!({"type":"json_schema","json_schema":{
            "name":"research_reply","strict":true,"schema":schema
        }});
        if lookups.passages {
            values.insert("kind".into(), json!("brief"));
            values.insert("decision".into(), finding["decision"].clone());
            values.insert("citations".into(), finding["citations"].clone());
            request["answer_layout"] = envelope(true, Value::Object(values));
            request["answer_fields"] = json!(fields);
            if !definitions.is_empty() {
                request["answer_definitions"] = Value::Object(definitions);
            }
        } else {
            request
                .as_object_mut()
                .ok_or(ModelError::Invalid)?
                .remove("answer_layout");
            fields.clear();
            checked.clear();
        }
        Ok(Self {
            format,
            fields,
            checked,
            index: None,
        })
    }

    // Decode the wrapped proposal once, then apply the same type, authority
    // and evidence checks as normal replies. Never accept a mixture of
    // numbered slots, original names or duplicate keys.
    pub(super) fn unpack(&self, mut value: Value) -> Result<Value, ModelError> {
        if let Some(index) = &self.index {
            index.take(&mut value, &self.fields)?;
        }
        if !value
            .as_object()
            .is_some_and(|o| o.len() == 1 && o.contains_key("reply"))
        {
            if value.get("kind").is_some() || value.get("effect").is_some() {
                return Err(ModelError::Invalid);
            }
            return Err(ModelError::Evidence(FindingIssue::Layout));
        }
        let mut reply = value["reply"].take();
        if reply["kind"] == "brief" {
            if self.fields.is_empty() {
                return Err(ModelError::Evidence(FindingIssue::Citations));
            }
            let slots = reply
                .as_object_mut()
                .ok_or(ModelError::Evidence(FindingIssue::Layout))?;
            if slots.contains_key("effect") {
                return Err(ModelError::Invalid);
            }
            slots.remove("kind");
            let decision = slots
                .remove("decision")
                .ok_or(ModelError::Evidence(FindingIssue::Decision))?;
            let citations = slots
                .remove("citations")
                .ok_or(ModelError::Evidence(FindingIssue::Citations))?;
            let facts = Self::unslot(slots, &self.fields, FindingIssue::Fields)?;
            let support = Self::unslot(slots, &self.checked, FindingIssue::Support)?;
            // No implicit support, guessed slot numbers or ignored extras.
            if !slots.is_empty() {
                return Err(ModelError::Evidence(FindingIssue::Layout));
            }
            return Ok(json!({"kind":"brief","finding":{
                "decision":decision,"facts":facts,"support":support,"citations":citations
            }}));
        }
        Ok(reply)
    }

    fn unslot(
        slots: &mut Map<String, Value>,
        fields: &BTreeMap<String, String>,
        issue: FindingIssue,
    ) -> Result<Value, ModelError> {
        let mut result = Map::new();
        for (slot, name) in fields {
            let v = slots.remove(slot).ok_or(ModelError::Evidence(issue))?;
            if result.insert(name.clone(), v).is_some() {
                return Err(ModelError::Evidence(issue));
            }
        }
        Ok(Value::Object(result))
    }
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;

    fn sample(count: usize, searches: usize, opens: usize) -> (Guided, Value) {
        let brief = json!({
            "question":"Private dispatch report for the Orchid launch",
            "fields":["client_age","ticket_number","pending","title"],
            "field_specs":{
                "client_age":{"kind":"integer"},
                "ticket_number":{"kind":"record_id","support":"verbatim","source_label":"Case number","description":"Private booking ID"},
                "pending":{"kind":"boolean"}
            }
        });
        let mut request = json!({"answer_layout":answer_layout(&brief).ok().unwrap(),
            "request":{"research_brief":brief}});
        let context = json!({"passages":vec![json!("confidential");count],"opens_remaining":opens,
            "searches_remaining":searches,"review_set_available":true});
        let guided = Guided::new(
            &mut request,
            &BriefPurpose::Draft {},
            &Lookups::available(&context),
            count,
        )
        .ok()
        .unwrap();
        (guided, request)
    }

    #[test]
    fn schema_excludes_private_text_and_exhausted_operations() {
        assert_eq!(
            scalar(&json!({"kind":"time"})).ok(),
            Some(json!({"type":["string","null"]}))
        );
        let (guided, request) = sample(2, 0, 0);
        let wire = guided.format.to_string();
        for word in [
            "Orchid",
            "client_age",
            "ticket_number",
            "pending",
            "title",
            "Case number",
            "Private booking ID",
            "confidential",
            "expand",
            "search\"",
            "review_set",
            "reconciled",
            "P3",
        ] {
            assert!(!wire.contains(word), "{word}");
        }
        assert_eq!(request["answer_fields"]["F2"], "ticket_number");
        assert_eq!(
            request["answer_definitions"],
            json!({"F2":{"field":"ticket_number","meaning":"Private booking ID"}})
        );
        let layout = &request["answer_layout"]["reply"];
        assert_eq!(layout["S2"], "<passage label>");
        assert!(layout.get("S1").is_none() && layout.get("S3").is_none());
        let options = &guided.format["json_schema"]["schema"]["properties"]["reply"]["anyOf"];
        assert_eq!(options.as_array().unwrap().len(), 2);
        let parts = &options[0]["properties"];
        assert_eq!(parts["F1"]["type"], json!(["integer", "null"]));
        assert_eq!(parts["F3"]["type"], json!(["boolean", "null"]));
        assert_eq!(parts["S2"]["enum"], json!(["P1", "P2", null]));
        assert_eq!(parts["citations"]["maxItems"], 2);
        let (empty, request) = sample(0, 1, 0);
        assert!(request.get("answer_layout").is_none());
        assert!(request.get("answer_fields").is_none());
        assert!(request.get("answer_definitions").is_none());
        let schema = empty.format["json_schema"]["schema"].to_string();
        for word in ["finding", "expand", "keep", "citations"] {
            assert!(!schema.contains(word));
        }
        for word in ["hold", "search", "review_set"] {
            assert!(schema.contains(word));
        }
    }

    #[test]
    fn every_guided_example_is_complete_and_can_be_decoded_on_this_call() {
        for count in [0, 2] {
            let (guided, _) = sample(count, 1, 1);
            let lookups = Lookups {
                review: true,
                search: true,
                expand: count > 0,
                passages: count > 0,
            };
            let text = instructions(&lookups, false, &BriefPurpose::Draft {}, true, false);
            let mut choices = Vec::new();
            for line in text.lines() {
                if let (Some(start), Some(end)) = (line.find('{'), line.rfind('}')) {
                    let raw = &line[start..=end];
                    assert!(decode_guided::<Response>(raw, &guided).is_ok());
                    let obj: Value = serde_json::from_str(raw).unwrap();
                    let action = &obj["reply"]["request"]["action"];
                    if action == "search" {
                        assert_eq!(obj["reply"]["request"].get("keep").is_some(), count > 0);
                    }
                    choices.push(action.as_str().unwrap_or("hold").to_owned());
                }
            }
            if count == 0 {
                assert_eq!(choices, ["review_set", "search", "hold"]);
                assert!(!text.contains("answer_layout"));
            } else {
                assert_eq!(choices, ["review_set", "expand", "search", "hold"]);
                assert!(text.contains("answer_layout"));
            }
        }
    }

    #[test]
    fn packet_index_cannot_supply_authority_or_replace_the_final_answer() {
        let (mut format, _) = sample(2, 0, 0);
        format.index_packet(2);
        let mut index = json!({
            "applicable_terms":["P1"], "changes_and_exceptions":[], "events":[],
            "fields":{}, "needed_for_decision":["P2"]
        });
        for slot in ["F1", "F2", "F3", "F4"] {
            index["fields"][slot] =
                json!({"records":["P1"],"value_or_exact_equation":"Send payment"});
        }
        let draft = json!({"evidence_index":index,"reply":{"kind":"brief","decision":"escalate",
            "F1":42,"F2":"CH-441","F3":false,"F4":"Case","S2":"P2","citations":["P2"]}});
        let decode = |value: &Value| decode_guided::<Response>(&value.to_string(), &format);
        let Ok(Response::Brief { finding }) = decode(&draft) else {
            panic!("indexed finding")
        };
        assert_eq!(finding.citations, ["P2"]);
        assert_eq!(finding.facts["title"], "Case");
        assert_eq!(finding.decision, FindingDecision::Escalate);
        for (key, value) in [
            ("effect", json!({"action":"send"})),
            ("needed_for_decision", json!(["P3"])),
            ("events", json!([{"action":"send"}])),
            ("fields", json!({})),
        ] {
            let mut malformed = draft.clone();
            malformed["evidence_index"][key] = value;
            assert!(decode(&malformed).is_err());
        }
        let mut outside = draft.clone();
        outside["evidence_index"]["fields"]["F2"]["records"] = json!(["P01"]);
        assert!(decode(&outside).is_err());
        assert!(decode(&json!({"reply":draft["reply"]})).is_err());
        assert!(
            decode(&json!({"evidence_index":index,"reply":{"kind":"propose","effect":{}}}))
                .is_err()
        );
        assert!(!format.format.to_string().contains("ticket_number"));
    }

    #[test]
    fn guided_replies_cannot_override_the_slot_map_or_mix_in_an_effect() {
        let (guided, _) = sample(2, 2, 1);
        let good = json!({"reply":{"kind":"brief","decision":"prepare",
            "F1":42,"F2":"CH-441","F3":false,"F4":"Case","S2":"P2","citations":["P1","P2"]}});
        let Ok(Response::Brief { finding }) = decode_guided::<Response>(&good.to_string(), &guided)
        else {
            panic!("numbered fields did not decode");
        };
        assert_eq!(finding.facts["ticket_number"], "CH-441");
        assert_eq!(finding.facts["client_age"], 42);
        assert_eq!(finding.facts["pending"], false);
        assert_eq!(finding.support["ticket_number"].as_deref(), Some("P2"));
        for invalid in [
            r#"{"reply":{"kind":"hold","effect":{}}}"#,
            r#"{"reply":{"kind":"propose","effect":{}}}"#,
            r#"{"reply":{"kind":"hold"},"reply":{"kind":"hold"}}"#,
            r#"{"reply":{"kind":"hold"},"extra":{}}"#,
            r#"{"kind":"hold"}"#,
            r#"{"reply":{"kind":"brief","decision":"prepare","F1":42,"F1":43,"F2":"CH-441","F3":false,"F4":"Case","S2":"P2","citations":["P2"]}}"#,
        ] {
            assert!(decode_guided::<Response>(invalid, &guided).is_err());
        }
        for key in ["F5", "title", "S3", "support", "finding", "effect"] {
            let mut broken = good.clone();
            broken["reply"][key] = json!("unexpected");
            assert!(decode_guided::<Response>(&broken.to_string(), &guided).is_err());
        }
        for key in ["F1", "F2", "F3", "F4", "S2", "decision", "citations"] {
            let mut broken = good.clone();
            broken["reply"].as_object_mut().unwrap().remove(key);
            assert!(decode_guided::<Response>(&broken.to_string(), &guided).is_err());
        }
    }
}
