use super::*;
use openemployee_domain::calculation::ResultValue;

fn proposal(value: Value) -> Option<Specification> {
    let choices = ["B2", "C2", "v2"]
        .into_iter()
        .enumerate()
        .map(|(index, name)| {
            (
                name.to_owned(),
                Selection {
                    citation_id: Uuid::from_u128(1 + u128::from(index == 2)),
                    offset: index,
                },
            )
        })
        .collect();
    decode(
        json!({"choices":[{"message":{"content":value.to_string()}}]}),
        &choices,
        2,
        &[],
    )
    .ok()
}

fn check(body: Value, values: &str, expected: &str, unit: Option<OutputUnit>) -> Specification {
    let plan = proposal(body).unwrap();
    assert_eq!(plan.output_unit, unit);
    let results = plan.formula.evaluate(&numbers(values)).unwrap();
    assert!(
        matches!(&results.last().unwrap(),
        ResultValue::Decimal{display,..} if display == expected),
        "{results:?}"
    );
    plan
}

#[test]
fn decimal_preference_changes_rates_but_not_gaps_or_untyped_results() {
    for (formula, before, after) in [
        ("PERCENT(B2,C2)", "75.00", "0.75"),
        ("CHANGE(B2,C2)", "-25.00", "-0.25"),
        ("RATIO(B2,C2)", "0.75", "0.75"),
        ("POINTS(B2,C2)", "-100.00", "-100.00"),
        ("B2/C2*hundred", "75.00", "75.00"),
    ] {
        let mut spec = proposal(json!({"formula":formula})).unwrap();
        let result = |s: &Specification| {
            let proof = s.formula.evaluate(&numbers("3 4")).unwrap();
            json!(proof.last().unwrap())["display"].clone()
        };
        assert_eq!(result(&spec), before);
        let inputs = spec.inputs.clone();
        decimal_rates(&mut spec);
        assert_eq!(result(&spec), after);
        assert_eq!(spec.inputs, inputs);
        if let Some(unit) = spec.output_unit {
            unit.check(&spec.formula).unwrap();
        }
        if formula.starts_with("CHANGE") {
            assert!(spec.formula.evaluate(&numbers("5 -2")).is_err());
        }
    }
}

#[test]
fn explicit_signed_amount_requests_do_not_accept_percent_growth() {
    assert!(signed_amount_change(
        "What was the signed change in fulfilled orders from 2031 to 2032?"
    ));
    assert!(signed_amount_change(
        "Calculate the signed change in energy from 2032 to 2031."
    ));
    for other in [
        "What was the signed percentage change in orders from 2031 to 2032?",
        "What is the signed change in interest rates from 2031 to 2032?",
        "What was the signed change in share from 2031 to 2032?",
        "What was the signed change in costs from 2031 to 2032 as a percentage?",
        "Compare the signed change in costs from 2031 to 2032",
        "Signed change in costs from March to April",
    ] {
        assert!(!signed_amount_change(other), "{other}");
    }
    for formula in [
        "CHANGE(C2,B2)",
        "PERCENT(C2-B2,B2)",
        "(C2-B2)/B2",
        "POINTS(C2,B2)",
    ] {
        assert!(
            !native_difference(&proposal(json!({"formula":formula})).unwrap()),
            "{formula}"
        );
    }
    assert!(native_difference(&check(
        json!({"formula":"C2-B2"}),
        "32 41",
        "-9.00",
        None
    )));
    assert!(native_difference(
        &proposal(json!({"steps":[{"op":"subtract","args":["C2","B2"]}]})).unwrap()
    ));
}

#[test]
fn a_rate_gap_is_not_relative_change_or_a_fraction() {
    for (formula, expected, unit) in [
        ("C2/B2", "1.25", None),
        ("RATIO(C2,B2)", "1.25", Some(OutputUnit::Ratio)),
        ("PERCENT(C2,B2)", "125.00", Some(OutputUnit::Percent)),
        ("CHANGE(C2,B2)", "25.00", None),
        ("POINTS(C2,B2)", "2.00", Some(OutputUnit::PercentagePoints)),
        ("C2-B2", "0.02", None),
        ("(C2-B2)*hundred", "2.00", None),
    ] {
        check(json!({"formula":formula}), "10% 8%", expected, unit);
    }
    check(
        json!({"formula":"POINTS(B2,C2)"}),
        "8% 10%",
        "-2.00",
        Some(OutputUnit::PercentagePoints),
    );
    check(json!({"formula":"CHANGE(B2,C2)"}), "8% 10%", "-20.00", None);
    check(
        json!({"formula":"PERCENT(C2,one)"}),
        "7.125%",
        "7.12",
        Some(OutputUnit::Percent),
    );
}

#[test]
fn the_same_mixed_operands_produce_both_explicit_units_without_rounding_midway() {
    for (function, op, expected, unit) in [
        ("PERCENT", "percent", "16.67", OutputUnit::Percent),
        ("RATIO", "ratio", "0.17", OutputUnit::Ratio),
    ] {
        let expression = check(
            json!({"formula":format!("{function}(v2,B2+C2)")}),
            "2 4 1",
            expected,
            Some(unit),
        );
        let program = check(
            json!({"steps":[
                {"op":"add","args":["B2","C2"]},
                {"op":op,"args":["v2","s0"]}
            ]}),
            "2 4 1",
            expected,
            Some(unit),
        );
        assert_eq!(expression, program);
        assert_eq!(expression.inputs[2].citation_id, Uuid::from_u128(2));
        assert_eq!(expression.inputs[2].offset, 2);
    }
}

#[test]
fn output_operations_are_terminal_and_must_have_grounded_inputs() {
    for formula in [
        "PERCENT(C2,B2)*hundred",
        "PERCENT(B2)",
        "POINTS(B2,C2,B2)",
        "PERCENT(B2,hundred)",
        "POINTS(B2,one)",
        "CHANGE(B2,C2)/B2",
        "RATIO(POINTS(B2,C2),B2)",
        "PERCENT(B2,v99)",
        "PERCENT(B2,10)",
    ] {
        assert!(proposal(json!({"formula":formula})).is_none(), "{formula}");
    }
    let plan = proposal(json!({"formula":"PERCENT(B2,C2)"})).unwrap();
    assert!(plan.formula.evaluate(&numbers("3 0")).is_err());
}

#[test]
fn stored_scale_and_signed_direction_are_separate_from_the_requested_unit() {
    for (scaled, formula, expected) in [
        ("percent", "POINTS(PCT(C12),PCT(B12))", "-0.35"),
        ("percent", "POINTS(PCT(B12),PCT(C12))", "0.35"),
        ("fractions", "POINTS(FRAC(C12),FRAC(B12))", "-35.00"),
        ("fractions", "POINTS(FRAC(B12),FRAC(C12))", "35.00"),
    ] {
        let source = row(&format!("A: Loss rate in {scaled}\tB: 0.55\tC: 0.20"));
        let (_, choices) = annotate(std::slice::from_ref(&source)).unwrap();
        let plan = decode(
            json!({"choices":[{"message":{"content":json!({"formula":formula}).to_string()}}]}),
            &choices,
            2,
            &[],
        )
        .unwrap();
        assert!(rates::grounded(&plan, std::slice::from_ref(&source)));
        let selected = plan
            .inputs
            .iter()
            .map(|input| {
                complete_numbers(&source.excerpt)
                    .find(|n| n.offset == input.offset)
                    .unwrap()
            })
            .collect::<Vec<_>>();
        let steps = plan.formula.evaluate(&selected).unwrap();
        assert!(
            matches!(steps.last(), Some(ResultValue::Decimal {display,..}) if display==expected),
            "{formula}: {steps:?}"
        );
    }
}

#[test]
fn mixed_scales_require_each_bare_rate_to_be_declared_without_scaling_a_mark_twice() {
    let table = row("A: prior, percent\tB: 3.5\tC: 4%");
    let mut note = row("Correction as a fraction: 0.025");
    note.locator = "Approved note".into();
    let rows = [table, note];
    let (_, choices) = annotate(&rows).unwrap();
    let parsed = |value: Value| {
        decode(
            json!({"choices":[{"message":{"content":value.to_string()}}]}),
            &choices,
            2,
            &[],
        )
        .unwrap()
    };
    let compact = parsed(json!({"formula":"POINTS(FRAC(v2),PCT(B12))"}));
    let structured = parsed(json!({"steps":[
        {"op":"from_fraction","args":["v2"]},
        {"op":"from_percent","args":["B12"]},
        {"op":"percentage_points","args":["s0","s1"]}
    ]}));
    assert_eq!(compact, structured);
    assert!(rates::grounded(&compact, &rows));
    assert!(
        matches!(compact.formula.evaluate(&numbers("0.025 3.5")).unwrap().last(),
        Some(ResultValue::Decimal {display,..}) if display=="-1.00")
    );
    for formula in [
        "POINTS(v2,B12)",
        "POINTS(FRAC(v2),B12)",
        "POINTS(C12,PCT(C12))",
        "PERCENT(PCT(C12),one)",
        "PERCENT(B12,one)",
    ] {
        assert!(
            !rates::grounded(&parsed(json!({"formula":formula})), &rows),
            "{formula}"
        );
    }
    for formula in [
        "POINTS(C12,PCT(B12))",
        "PERCENT(C12,one)",
        "PERCENT(B12,v2)",
    ] {
        assert!(
            rates::grounded(&parsed(json!({"formula":formula})), &rows),
            "{formula}"
        );
    }
}

fn rate_suggestion(rows: &[KnowledgeHit], formula: &str) -> bool {
    let (_, choices) = annotate(rows).unwrap();
    let content = json!({"formula": formula}).to_string();
    let plan = decode(
        json!({"choices":[{"message":{"content":content}}]}),
        &choices,
        2,
        &[],
    )
    .unwrap_or_else(|_| panic!("invalid test expression: {formula}"));
    rates::grounded(&plan, rows)
}

#[test]
fn bare_rate_conversions_require_a_declared_source_scale() {
    for (label, formula) in [
        ("Loss rate in percent", "PERCENT(PCT(B12),one)"),
        ("Loss rate in fractions", "PERCENT(FRAC(B12),one)"),
    ] {
        let source = row(&format!("A: {label}\tB: 0.55\tC: 0.20"));
        assert!(rate_suggestion(&[source], formula), "{label}: {formula}");
    }
    for (label, formula) in [
        ("Loss rate", "POINTS(FRAC(C12),FRAC(B12))"),
        ("Loss rate", "POINTS(PCT(C12),PCT(B12))"),
        ("Expense ratio", "PERCENT(FRAC(B12),one)"),
        ("Duration", "PERCENT(FRAC(B12),one)"),
        ("Percentile", "PERCENT(PCT(B12),one)"),
        ("In percent or fractions", "PERCENT(FRAC(B12),one)"),
        ("Loss rate in percent", "PERCENT(FRAC(B12),one)"),
        ("Loss rate in fractions", "PERCENT(PCT(B12),one)"),
        ("Loss rate in percentage points", "PERCENT(PCT(B12),one)"),
    ] {
        let source = row(&format!("A: {label}\tB: 0.55\tC: 0.20"));
        assert!(!rate_suggestion(&[source], formula), "{label}: {formula}");
    }
}

#[test]
fn a_rate_does_not_borrow_an_unrelated_values_scale() {
    for text in [
        "A: Loss rate\tB: prior year percent\tC: 0.20",
        "A: Loss rate\tB: 5%\tC: 0.20",
        "A: 5%\tB: prior\tC: 0.20",
    ] {
        assert!(
            !rate_suggestion(&[row(text)], "PERCENT(PCT(C12),one)"),
            "{text}"
        );
    }
    for (text, expected) in [
        ("Correction: 0.20; target is 50%", false),
        ("Correction: 0.20 versus 50%", false),
        ("Correction in percent: 0.20", true),
        ("Correction: 0.20 percent", true),
        ("Correction: 0.20 percent or fraction", false),
    ] {
        let mut note = row(text);
        note.locator = "Approved note".into();
        assert_eq!(
            rate_suggestion(&[note], "PERCENT(PCT(v0),one)"),
            expected,
            "{text}"
        );
    }
}

#[test]
fn table_unit_columns_authorize_only_their_own_rate_values() {
    let mut header = row("A: Measure\tB: Unit\tC: 2025");
    header.locator = "Row 1 / A:C".into();
    let data = KnowledgeHit {
        citation_id: Uuid::new_v4(),
        locator: "Row 12 / A:C".into(),
        excerpt: "A: Loss rate\tB: percent\tC: 0.20".into(),
        ..header.clone()
    };
    let rows = [header.clone(), data.clone()];
    assert!(rate_suggestion(&rows, "PERCENT(PCT(C12),one)"));
    assert!(!rate_suggestion(&rows, "PERCENT(FRAC(C12),one)"));
    header.source_revision = "outdated".into();
    assert!(!rate_suggestion(&[header, data], "PERCENT(PCT(C12),one)"));
}
