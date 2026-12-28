//! The requester sets the question. A worker can always raise a concern,
//! but it cannot convert an estimate into a completed event.
use super::*;

#[derive(Default, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BriefPurpose {
    #[default]
    #[serde(skip)]
    Unspecified,
    Draft {},
    Reconcile {
        outcome_field: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "completion"
        )]
        completion: Option<Completion>,
    },
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Completion {
    pub label: String,
    pub equals: String,
}

// Absence preserves the original request. An explicit null is not a rule.
fn completion<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<Completion>, D::Error> {
    Completion::deserialize(de).map(Some)
}

impl BriefPurpose {
    pub(super) fn completion(&self) -> Option<(&str, &Completion)> {
        match self {
            Self::Reconcile {
                outcome_field,
                completion: Some(rule),
            } => Some((outcome_field, rule)),
            _ => None,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BriefReview {
    pub purpose: BriefPurpose,
    pub proposed_decision: Decision,
}

impl Request {
    pub(super) fn valid_purpose(&self) -> bool {
        match &self.purpose {
            BriefPurpose::Unspecified | BriefPurpose::Draft {} => true,
            BriefPurpose::Reconcile {
                outcome_field,
                completion,
            } => self.field_specs.get(outcome_field).is_some_and(|spec| {
                matches!(spec.support, Some(Requirement::Verbatim))
                    && completion.as_ref().is_none_or(|rule| {
                        spec.source_label
                            .as_ref()
                            .is_some_and(|label| label != &rule.label)
                            && valid_label(&rule.label)
                            && valid(&rule.equals, 120)
                            && !rule.equals.contains(['\u{2028}', '\u{2029}'])
                    })
            }),
        }
    }
}

impl Finding {
    pub(super) fn apply_purpose(
        &mut self,
        request: Request,
        proposed_decision: Decision,
        shown: &[Value],
    ) {
        let Request {
            purpose, question, ..
        } = request;
        self.decision = match (&purpose, self.decision) {
            (BriefPurpose::Unspecified, _) => return,
            (_, Decision::Escalate) => Decision::Escalate,
            (BriefPurpose::Draft {}, _) => Decision::Prepare,
            (BriefPurpose::Reconcile { outcome_field, .. }, Decision::Reconciled)
                if self.has_record(&question, outcome_field, shown) =>
            {
                Decision::Reconciled
            }
            (BriefPurpose::Reconcile { .. }, _) => Decision::Escalate,
        };
        self.review = Some(BriefReview {
            purpose,
            proposed_decision,
        });
    }

    // resolve_support has already matched the value to this exact passage.
    // A matching procedure or a superseded record can inform the review,
    // but neither can anchor the proposed outcome.
    fn has_record(&self, question: &str, field: &str, shown: &[Value]) -> bool {
        let Some(FieldSupport::Verbatim { citation }) = self.support.get(field) else {
            return false;
        };
        let Some(value) = self.facts.get(field).and_then(Value::as_str) else {
            return false;
        };
        shown.iter().any(|p| {
            p["citation"].as_str().and_then(|s| Uuid::parse_str(s).ok()) == Some(*citation)
                && p["authority"] == "record"
                && p.get("handbook_topics").is_none()
                && !record_keys::other_record(
                    question,
                    ["title", "location", "text"]
                        .into_iter()
                        .filter_map(|k| p[k].as_str()),
                )
                && !record_keys::other_visible_row(
                    question,
                    p["title"].as_str().unwrap_or_default(),
                    p["location"].as_str().unwrap_or_default(),
                    p["text"].as_str().unwrap_or_default(),
                    value,
                )
                && (p.get("owner_precedence").is_none()
                    || p["owner_precedence"]["status"] == "governing")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> Value {
        json!({"research_brief":{
            "question":"Which delivery receipt records the handoff?",
            "purpose":{"kind":"reconcile","outcome_field":"receipt"},
            "fields":["receipt"],
            "field_specs":{"receipt":{"kind":"record_id","support":"verbatim"}}
        }})
    }

    #[test]
    fn completion_needs_a_distinct_named_line_and_an_unambiguous_value() {
        let mut input = request();
        let rule = json!({"label":"État", "equals":"Reçu"});
        input["research_brief"]["purpose"]["completion"] = rule.clone();
        assert!(parse(&input).is_err());
        input["research_brief"]["field_specs"]["receipt"]["source_label"] = json!("Bon");
        let req = parse(&input).unwrap();
        assert_eq!(json!(req.purpose), input["research_brief"]["purpose"]);
        for invalid in [
            Value::Null,
            json!({}),
            json!({"label":"État"}),
            json!({"label":"Bon","equals":"Reçu"}),
            json!({"label":"État:","equals":"Reçu"}),
            json!({"label":"État","equals":"Reçu","any":true}),
            json!({"label":"État","equals":""}),
            json!({"label":"État","equals":" Reçu"}),
            json!({"label":"État","equals":"Reçu\nproposé"}),
            json!({"label":"État","equals":"Reçu\u{2028}proposé"}),
            json!({"label":"État","equals":"日".repeat(41)}),
        ] {
            input["research_brief"]["purpose"]["completion"] = invalid;
            assert!(parse(&input).is_err(), "{input}");
        }
        input["research_brief"]["purpose"] = json!({"kind":"draft","completion":rule});
        assert!(parse(&input).is_err());
    }

    #[test]
    fn require_declared_verbatim_field_for_reconciliation() {
        let mut input = request();
        assert!(parse(&input).is_ok());
        for purpose in [
            Value::Null,
            json!({"kind":"unspecified"}),
            json!({"kind":"reconcile"}),
            json!({"kind":"reconcile","outcome_field":"total"}),
            json!({"kind":"draft","outcome_field":"receipt"}),
        ] {
            input["research_brief"]["purpose"] = purpose;
            assert!(parse(&input).is_err(), "{input}");
        }
        let mut input = request();
        for invalid in [
            json!({"kind":"integer","support":"source_number"}),
            json!({"kind":"text","support":"calculation"}),
            json!({"kind":"record_id"}),
        ] {
            input["research_brief"]["field_specs"]["receipt"] = invalid;
            input["reviewed_calculation"] = json!({});
            assert!(parse(&input).is_err(), "{input}");
        }
    }

    #[test]
    fn another_rows_status_cannot_reconcile_the_named_order() {
        let citation = Uuid::new_v4();
        let mut input = request();
        input["research_brief"]["question"] = json!("What is the status of PO-217?");
        input["research_brief"]["field_specs"]["receipt"]["kind"] = json!("text");
        let check = |status: &str| {
            let req = parse(&input).unwrap();
            let shown = [
                json!({"citation":citation,"authority":"record","title":"Orders",
                "location":"Dispatch register","text":"PO-217: Waiting\nPO-271: Delivered"}),
            ];
            let mut finding: Finding = serde_json::from_value(json!({
                "decision":"reconciled","facts":{"receipt":status},
                "citations":[citation],"support":{"receipt":{"kind":"verbatim","citation":citation}}
            }))
            .unwrap();
            assert!(finding.resolve_support(&req, &shown, None));
            finding.apply_purpose(req, Decision::Reconciled, &shown);
            finding
        };
        assert_eq!(check("Waiting").decision, Decision::Reconciled);
        let mismatch = check("Delivered");
        assert_eq!(mismatch.decision, Decision::Escalate);
        assert_eq!(
            mismatch.review.unwrap().proposed_decision,
            Decision::Reconciled
        );
    }

    #[test]
    fn a_different_month_cannot_close_the_reconciliation() {
        let citation = Uuid::new_v4();
        let mut input = request();
        input["research_brief"]["question"] = json!("Settlement for 2026-08?");
        input["research_brief"]["field_specs"]["receipt"]["kind"] = json!("text");
        let shown = [json!({
            "citation": citation, "authority": "record", "title": "Quarterly settlement",
            "location": "Ledger", "text": "2026-08 | North | Pending\n2026-09 | North | Released"
        })];
        for (status, expected) in [
            ("Pending", Decision::Reconciled),
            ("Released", Decision::Escalate),
        ] {
            let req = parse(&input).unwrap();
            let mut finding: Finding = serde_json::from_value(json!({
                "decision":"reconciled", "facts":{"receipt":status},
                "citations":[citation], "support":{"receipt":{"kind":"verbatim","citation":citation}}
            })).unwrap();
            assert!(finding.resolve_support(&req, &shown, None));
            finding.apply_purpose(req, Decision::Reconciled, &shown);
            assert_eq!(finding.decision, expected);
            assert_eq!(
                finding.review.unwrap().proposed_decision,
                Decision::Reconciled
            );
        }
    }

    #[test]
    fn a_receipt_for_another_order_cannot_settle_the_requested_one() {
        let chosen = Uuid::new_v4();
        let other = Uuid::new_v4();
        let mut input = request();
        input["research_brief"]["question"] = json!("Which receipt closed PO-217?");
        let check = |order: &str| {
            let req = parse(&input).unwrap();
            let shown = [
                json!({"citation":chosen,"authority":"record","title":order,"text":"Received: REC-44."}),
                json!({"citation":other,"authority":"record","title":"PO-217","text":"Pending."}),
            ];
            let mut finding: Finding = serde_json::from_value(json!({
                "decision":"reconciled","facts":{"receipt":"REC-44"},
                "citations":[chosen,other],"support":{"receipt":{"kind":"verbatim","citation":chosen}}
            })).unwrap();
            assert!(finding.resolve_support(&req, &shown, None));
            finding.apply_purpose(req, Decision::Reconciled, &shown);
            finding
        };
        let mismatch = check("PO-271");
        assert_eq!(mismatch.decision, Decision::Escalate);
        assert_eq!(mismatch.facts["receipt"], "REC-44");
        assert_eq!(
            mismatch.review.unwrap().proposed_decision,
            Decision::Reconciled
        );
        assert_eq!(check("PO-217").decision, Decision::Reconciled);
        assert_eq!(check("Warehouse").decision, Decision::Reconciled);
    }

    #[test]
    fn only_the_named_record_can_support_a_reconciliation_and_review_never_upgrades() {
        let mut input = request();
        let record = Uuid::new_v4();
        let other = Uuid::new_v4();
        let check = |request: &Value, proposed, mut passage: Value| {
            let req = parse(request).unwrap();
            passage["citation"] = json!(record);
            passage["text"] = json!("Delivered: PAL-717.");
            let shown = [
                passage,
                json!({"citation":other,"text":"See PAL-717.","authority":"record"}),
            ];
            let mut finding: Finding=serde_json::from_value(json!({
                "decision":proposed,"facts":{"receipt":"PAL-717"},
                "citations":[record,other],"support":{"receipt":{"kind":"verbatim","citation":record}}
            })).unwrap();
            assert!(finding.resolve_support(&req, &shown, None));
            finding.apply_purpose(req, proposed, &shown);
            if let Some(review) = &finding.review {
                assert_eq!(review.proposed_decision, proposed);
            }
            finding
        };
        use Decision::*;
        let actual = json!({"authority":"record"});
        for passage in [
            json!({"authority":"procedure"}),
            json!({"authority":"communication"}),
            json!({"authority":"record","handbook_topics":["policy"]}),
            json!({"authority":"record","owner_precedence":{"status":"superseded"}}),
        ] {
            let result = check(&input, Reconciled, passage);
            assert_eq!(result.decision, Escalate);
            assert_eq!(result.facts["receipt"], "PAL-717");
        }
        for (proposed, expected) in [
            (Prepare, Escalate),
            (Escalate, Escalate),
            (Reconciled, Reconciled),
        ] {
            let draft = check(&input, proposed, actual.clone());
            assert_eq!(draft.decision, expected);
            let gaps = draft.gaps(&parse(&input).unwrap());
            if proposed == Prepare {
                assert_eq!(
                    serde_json::to_value(gaps).unwrap(),
                    json!([
                        {"stage":"disposition","reason":"draft_only","field":"receipt"}
                    ])
                );
            } else {
                // An explicit escalation alone is not evidence that the
                // receipt was missing, stale, or from a conflicting record.
                assert!(gaps.is_empty());
            }
        }
        input["research_brief"]["purpose"] = json!({"kind":"draft"});
        assert_eq!(check(&input, Reconciled, actual.clone()).decision, Prepare);
        assert_eq!(check(&input, Escalate, actual.clone()).decision, Escalate);
        input["research_brief"]
            .as_object_mut()
            .unwrap()
            .remove("purpose");
        let legacy = check(&input, Reconciled, actual);
        assert_eq!(legacy.decision, Reconciled);
        assert!(legacy.review.is_none());
    }
}
