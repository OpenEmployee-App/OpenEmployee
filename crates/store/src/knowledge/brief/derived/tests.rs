use super::*;

fn input() -> Value {
    json!({"research_brief":{
        "question":"Check quantity times unit price and delivery window.",
        "fields":["units","price","start","end"],
        "field_specs":{
            "units":{"kind":"integer","support":"source_number"},
            "price":{"kind":"number","support":"source_number"},
            "start":{"kind":"date","support":"verbatim"},
            "end":{"kind":"date","support":"verbatim"}
        },
        "derived":{
            "total":{"operator":"multiply","left":"units","right":"price","places":2},
            "days":{"operator":"days_between","left":"start","right":"end","places":0}
        }
    }})
}

fn run(input: &Value, text: &str, price: Value) -> Finding {
    let req = parse(input).unwrap();
    let citation = Uuid::new_v4();
    let shown = [json!({"citation":citation,"text":text})];
    let mut draft: Finding = serde_json::from_value(json!({
        "decision":"prepare","facts":{"units":3,"price":price,"start":"2028-02-28","end":"2028-03-01"},
        "citations":[citation]
    })).unwrap();
    draft.support_review = Some(SupportReview {
        reservation_id: Uuid::new_v4(),
        request_sha256: "0".repeat(64),
        verdicts: [
            ("units".into(), ApplicabilityVerdict::Supported),
            (
                "price".into(),
                if price.is_null() {
                    ApplicabilityVerdict::Insufficient
                } else {
                    ApplicabilityVerdict::Supported
                },
            ),
        ]
        .into(),
    });
    for (field, value) in &draft.facts {
        if value.is_null() {
            draft.decision = Decision::Escalate;
        } else if let Some(number) = value.as_number() {
            let token = openemployee_domain::calculation::source_number(text, number).unwrap();
            draft.support.insert(
                field.clone(),
                FieldSupport::SourceNumber {
                    citation,
                    raw: token.raw,
                    offset: token.offset,
                },
            );
        } else {
            draft
                .support
                .insert(field.clone(), FieldSupport::Verbatim { citation });
        }
    }
    assert!(draft.resolve_support(&req, &shown, None));
    draft.derive_outputs(&req).unwrap();
    draft
}

#[test]
fn preserves_fixed_point_rounding_and_leap_days_across_serialization() {
    let req = input();
    let draft = run(
        &req,
        "3 units at $0.335 between 2028-02-28 and 2028-03-01.",
        json!(0.335),
    );
    let wire = serde_json::to_value(&draft).unwrap();
    assert_eq!(wire["facts"]["total"], "1.00");
    assert_eq!(wire["facts"]["days"], "2");
    assert_eq!(
        wire["support"]["total"],
        json!({"kind":"derived","operator":"multiply","left":"units","right":"price","places":2})
    );
    let reopened: Finding = serde_json::from_value(wire).unwrap();
    assert_eq!(reopened.support, draft.support);
    assert_eq!(reopened.decision, Decision::Prepare);
}

#[test]
fn preserve_known_facts_on_missing_ambiguous_or_zero_operands() {
    let mut req = input();
    req["research_brief"]["derived"]["total"]["operator"] = json!("divide");
    for price in [Value::Null, json!(0), json!(3)] {
        let draft = run(
            &req,
            "3 units. Price 0. From 2028-02-28 to 2028-03-01.",
            price.clone(),
        );
        assert_eq!(draft.decision, Decision::Escalate);
        assert_eq!(draft.facts["days"], "2");
        assert_eq!(draft.facts["units"], 3);
        assert!(draft.facts["total"].is_null());
        assert!(!draft.support.contains_key("total"));
        let gaps = serde_json::to_value(draft.gaps(&parse(&req).unwrap())).unwrap();
        let expected = if price.is_null() {
            json!([
                {"stage":"evidence","reason":"support_insufficient","field":"price"},
                {"stage":"calculation","reason":"missing_input","field":"total","inputs":["price"]}
            ])
        } else if price == 0 {
            json!([{"stage":"calculation","reason":"zero_divisor","field":"total","inputs":["price"]}])
        } else {
            json!([{"stage":"calculation","reason":"same_source_number","field":"total","inputs":["units","price"]}])
        };
        assert_eq!(gaps, expected);
    }
}

#[test]
fn same_unit_changes_retain_the_unit_and_cannot_be_mixed_or_relabelled() {
    let mut req = input();
    let brief = &mut req["research_brief"];
    brief["field_specs"]["units"]["source_label"] = json!("Approved");
    brief["field_specs"]["price"]["source_label"] = json!("Delivered");
    for field in ["units", "price"] {
        brief["field_specs"][field]["source_unit"] = json!("kg");
    }
    brief["derived"]["total"]["unit"] = json!("kg");
    brief["derived"]["total"]["operator"] = json!("subtract");
    let text = "Approved: 3 kg\nDelivered: 4.125 kg\nDates: 2028-02-28 and 2028-03-01.";
    let result = run(&req, text, json!(4.125));
    assert_eq!(result.facts["total"], "-1.12 kg");
    assert_eq!(result.facts["days"], "2");
    let wire = serde_json::to_value(&result).unwrap();
    assert_eq!(wire["support"]["total"]["unit"], "kg");
    let reopened: Finding = serde_json::from_value(wire).unwrap();
    assert_eq!(reopened.support, result.support);
    let mut plus = req.clone();
    plus["research_brief"]["derived"]["total"]["operator"] = json!("add");
    assert_eq!(run(&plus, text, json!(4.125)).facts["total"], "7.12 kg");
    let missing = run(&req, text, Value::Null);
    assert!(missing.facts["total"].is_null() && !missing.support.contains_key("total"));
    assert_eq!(missing.decision, Decision::Escalate);
    let mut dates = req.clone();
    dates["research_brief"]["derived"]["days"]["unit"] = json!("kg");
    assert!(parse(&dates).is_err());
    for (pointer, value) in [
        ("/derived/total/unit", json!("lb")),
        ("/derived/total/unit", Value::Null),
        ("/derived/total/operator", json!("divide")),
        ("/derived/total/operator", json!("multiply")),
        ("/field_specs/units/source_unit", json!("KG")),
        ("/field_specs/price/source_unit", json!("g")),
        ("/field_specs/price/source_unit", Value::Null),
    ] {
        let mut changed = req.clone();
        *changed["research_brief"].pointer_mut(pointer).unwrap() = value;
        assert!(parse(&changed).is_err(), "{pointer}");
    }
}

#[test]
fn reviewed_source_marks_must_agree_for_sums_and_differences() {
    for (operator, expected) in [("add", "3.05"), ("subtract", "2.95")] {
        let mut input = input();
        input["research_brief"]["derived"]["total"]["operator"] = json!(operator);
        let request = parse(&input).unwrap();
        for (first, second, compatible) in [
            ("$3", "5%", false),
            ("$3", "\u{665}\u{66a}", false),
            ("300%", "$0.05", false),
            ("$3", "0.05", false),
            ("3", "5%", false),
            ("$3", "$0.05", true),
            ("300%", "\u{665}\u{66a}", true),
            ("3", "0.05", true),
        ] {
            let text =
                format!("First: {first}\nSecond: {second}\nDates: 2028-02-28 and 2028-03-01.");
            let draft = run(&input, &text, json!(0.05));
            assert_eq!(draft.facts["days"], "2");
            assert_eq!(draft.facts["price"], 0.05);
            assert_eq!(draft.facts["units"], 3);
            if compatible {
                assert_eq!(draft.facts["total"], expected, "{text}");
                assert_eq!(draft.decision, Decision::Prepare);
            } else {
                assert!(
                    draft.facts["total"].is_null() && !draft.support.contains_key("total"),
                    "{text}"
                );
                assert_eq!(draft.decision, Decision::Escalate);
                assert_eq!(
                    json!(draft.gaps(&request)),
                    json!([
                        {"stage":"calculation", "reason":"incompatible_units",
                         "field":"total", "inputs":["units","price"]}
                    ])
                );
            }
        }
    }
}

#[test]
fn reject_unverified_inputs_implicit_constants_cycles_and_collisions() {
    for (pointer, bad) in [
        ("/derived/total/left", json!("days")),
        ("/derived/total/left", json!("price")),
        ("/derived/total/right", json!("missing")),
        ("/derived/total/right", json!(100)),
        ("/derived/total/operator", json!("execute")),
        ("/derived/days/operator", json!("add")),
        ("/derived/days/places", json!(1)),
        ("/derived/total/places", json!(19)),
        ("/field_specs/price/support", Value::Null),
        ("/field_specs/end/support", Value::Null),
    ] {
        let mut bad_input = input();
        *bad_input["research_brief"].pointer_mut(pointer).unwrap() = bad;
        assert!(parse(&bad_input).is_err(), "{pointer}");
    }
    let mut req = input();
    let outputs = &mut req["research_brief"]["derived"];
    outputs["UNITS"] = outputs["total"].clone();
    assert!(parse(&req).is_err());
}
