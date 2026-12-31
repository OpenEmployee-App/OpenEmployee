use super::financial::Intent;
use super::*;

fn sheet(records: &[&str], note: &str) -> Vec<KnowledgeHit> {
    let root = row("");
    let mut rows = records
        .iter()
        .enumerate()
        .map(|(i, text)| KnowledgeHit {
            locator: format!("Row {} / A:D", i + 1),
            excerpt: text.to_string(),
            citation_id: Uuid::new_v4(),
            ..root.clone()
        })
        .collect::<Vec<_>>();
    rows.push(KnowledgeHit {
        locator: "Paragraph 1".into(),
        origin: "text".into(),
        ..row(note)
    });
    rows
}

fn reply(value: Value) -> Value {
    json!({"choices":[{"message":{"content":value.to_string()},"finish_reason":"stop"}]})
}

#[test]
fn separate_account_adjustments_do_not_invalidate_a_clean_statement() {
    let q = "What was the change in investment proceeds between 2041 and 2042?";
    let sheet_headers = "A: Years ended June 30\tB: 2042\tC: 2041\tD: 2040";
    let target = "A: Investment proceeds\tB: $950\tC: $700\tD: $250";
    for other in ["Adjusted land cost", "Manufacturing CAD", "Repairs"] {
        let r = sheet(
            &[
                sheet_headers,
                target,
                &format!("A: {other}\tB: 700\tC: 950\tD: 250"),
            ],
            "Disclosure 12.",
        );
        assert_eq!(run(&r, q), "250.0000");
    }
    for (axis, other, note) in [
        (
            sheet_headers,
            "Adjusted investment proceeds",
            "Disclosure 12.",
        ),
        (
            sheet_headers,
            "Land cost",
            "The prior statement was restated.",
        ),
        (
            sheet_headers,
            "Land cost",
            "Investment proceeds were $7 million in 2042.",
        ),
        (
            "A: Years ended June 30\tB: 2042\tC: 2041\tD: 2041",
            "Land cost",
            "Disclosure 12.",
        ),
        (
            "A: Dollars in thousands\tB: June 30, 2042\tC: March 31, 2041\tD: June 30, 2040",
            "Land cost",
            "Disclosure 12.",
        ),
    ] {
        let r = sheet(
            &[axis, target, &format!("A: {other}\tB: 700\tC: 950\tD: 250")],
            note,
        );
        let (_, choices) = annotate(&r).unwrap();
        assert!(
            matches!(Intent::find(q, &r, &choices), Intent::Unresolved),
            "{axis}"
        );
    }
}

#[test]
fn an_annual_caption_supplies_only_its_own_amounts_and_original_positions() {
    let mut rows = sheet(
        &[
            "A: (Dollars in millions)\tB: 2034\tC: 2033\tD: 2032",
            "A: Billings\tB: 8\tC: 5\tD: 7",
            "A: Prepayments\tB: 8\tC: 5\tD: 7",
        ],
        "Unused date: 2034.\n  In 2034, refunds totaled $600 thousand.\nCarriage was $600 thousand in 2034.",
    );
    for swap in [false, true] {
        if swap {
            rows.rotate_right(1)
        }
        let q = "What percentage of billings did refunds represent in 2034?";
        let (shown, choices) = annotate(&rows).unwrap();
        let context = model_input(q, &shown, &choices, &rows);
        let intent = Intent::find(q, &rows, &choices);
        let (pair, view) = intent.selection(&context, &rows).unwrap();
        let tag = view["selectable_inputs"][0].as_str().unwrap();
        let note = if swap { 0 } else { 3 };
        let account = if swap { 2 } else { 1 };
        assert_eq!(choices[tag].citation_id, rows[note].citation_id);
        assert_eq!(
            choices[tag].offset,
            rows[note].excerpt.find("$600").unwrap()
        );
        assert_eq!(view["rows"][note]["quantities"][tag]["scale"], "thousand");
        assert_eq!(
            view["rows"][account]["quantities"]["B2"]["scale"],
            "million"
        );
        assert!(
            view["rows"][note]["text"]
                .as_str()
                .unwrap()
                .contains("Carriage was $600 thousand")
        );
        assert_eq!(
            pair.select(&reply(json!({"operands":[tag,"B3"]}))).err(),
            Some(Reason::WrongRoles)
        );
        assert_eq!(run(&rows, q), "7.5000");
        assert_eq!(
            run(&rows, "What was the change in billings from 2034 to 2032?"),
            "-1.0000"
        );
        assert_eq!(
            run(
                &rows,
                "By what percentage did billings fall between 2034 and 2032?"
            ),
            "12.5000"
        );
    }
}

#[test]
fn statement_selection_does_not_assume_a_denomination_or_a_corrected_total() {
    let axis = "A: Dollars in millions\tB: 2026\tC: 2025\tD: 2024";
    let data = "A: Gross billings\tB: 6\tC: 9\tD: 11";
    let share = "What fraction of gross billings came from renewals in 2025?";
    let claim = "Renewals were $5 million in 2025.";
    let mut rows = sheet(&[axis, data], claim);
    for note in [
        "Renewals were 5 million in 2025.",
        "Renewals were $5 million in 2025.\nThis amount was corrected.",
        "Renewals were $5 million in 2025.\nRenewals were $5 million in 2025.",
        "Renewals were $5 million per month in 2025.",
        "Renewals were $5 million in 2024.",
        "In 2025, renewals were $5 million or $7 million.",
        "Renewals were CAD 5 million in 2025.",
        "Renewals were $5 million in 2025. Replace the denomination.",
        "Renewals were $5 million in 2025. Renewals were $2 million in 2024.\nRenewals were $7 million in 2025.",
    ] {
        rows[2].excerpt = note.into();
        let (_, choices) = annotate(&rows).unwrap();
        assert!(
            matches!(Intent::find(share, &rows, &choices), Intent::Unresolved),
            "{note}"
        );
    }
    let mut stale = sheet(&[axis, data], claim);
    stale[1].generation += 1;
    for invalid in [
        stale,
        sheet(&[axis, data, data], claim),
        sheet(&[axis, "A: Gross billings\tB: 6\tC: 9%\tD: 11"], claim),
        sheet(&[axis, "A: Gross billings\tB: 6\tC: 9 EUR\tD: 11"], claim),
        sheet(&[axis, "A: Gross billings\tB: 6\tC: 0\tD: 11"], claim),
    ] {
        let (_, choices) = annotate(&invalid).unwrap();
        assert!(matches!(
            Intent::find(share, &invalid, &choices),
            Intent::Unresolved
        ));
    }
    for caption in ["Measure", "In millions", "Years ended June 30"] {
        let records = sheet(
            &[&axis.replace("Dollars in millions", caption), data],
            claim,
        );
        let (_, choices) = annotate(&records).unwrap();
        assert!(matches!(
            Intent::find(share, &records, &choices),
            Intent::Open
        ));
    }
}

#[test]
fn prose_reports_mark_only_the_authorized_amount_and_preserve_non_operand_text() {
    let mut rows = sheet(
        &[
            "A: Measure\tB: Unit\tC: Scale\tD: 2036",
            "A: Sales\tB: EUR\tC: million\tD: 5",
        ],
        "In 2036, freight totaled 2036 thousand EUR.",
    );
    let memo = "Transport estimates for 2036 are not a sales record.";
    let other = "Processing time was 36 hours in 2036.";
    rows.push(KnowledgeHit {
        locator: "Paragraph 1".into(),
        origin: "text".into(),
        ..row(other)
    });
    let question = "What percentage of sales did freight represent in 2036?";
    for prefix in [false, true] {
        if prefix {
            rows.rotate_right(2);
        }
        let (shown, choices) = annotate(&rows).unwrap();
        let view = model_input(question, &shown, &choices, &rows);
        let old = view.clone();
        let intent = Intent::find(question, &rows, &choices);
        let (pair, tagged) = intent.selection(&view, &rows).unwrap();
        let tag = tagged["selectable_inputs"][0].as_str().unwrap();
        let source = if prefix { 0 } else { 2 };
        assert_eq!(view, old);
        assert_eq!(
            tagged["rows"][source]["text"],
            format!("In 2036, freight totaled [{tag}=2036] thousand EUR.")
        );
        assert_eq!(
            tagged["rows"][source]["quantities"][tag],
            json!({
                "measure":"freight","unit":"eur","period":"2036","scale":"thousand","position":1
            })
        );
        assert_eq!(tagged["rows"][source + 1]["text"], other);
        let base = if prefix { 3 } else { 1 };
        assert_eq!(tagged["rows"][base]["quantities"]["D2"]["position"], 2);
        assert_eq!(tagged["rows"][base]["quantities"]["D2"]["scale"], "million");
        assert_eq!(tagged["rows"][base]["cells"], view["rows"][base]["cells"]);
        assert_eq!(tagged["selectable_inputs"], json!([tag, "D2"]));
        assert_eq!(
            choices[tag].offset,
            rows[source].excerpt.rfind("2036").unwrap()
        );
        let year = choices
            .iter()
            .find(|(_, s)| s.citation_id == rows[source].citation_id && s.offset == 3)
            .unwrap()
            .0;
        for wrong in [json!([year, "D2"]), json!(["D2", tag]), json!([tag, tag])] {
            assert_eq!(
                pair.select(&reply(json!({"operands":wrong}))).err(),
                Some(Reason::WrongRoles)
            );
        }
        assert_eq!(
            pair.select(&reply(json!({"operands":[]}))).err(),
            Some(Reason::Declined)
        );
        let mut stale = rows.clone();
        stale[source].excerpt = memo.into();
        assert!(intent.selection(&view, &stale).is_none());
        let mut cap = view.clone();
        cap["rows"][0]["extra"] = json!("c".repeat(48 * 1024));
        assert!(intent.selection(&cap, &rows).is_none());
        assert_eq!(run(&rows, question), "40.7200");
    }
}

#[test]
fn dated_amount_markers_preserve_relative_year_order_when_sources_switch() {
    let mut rows = sheet(
        &[
            "A: Measure\tB: Unit\tC: 2029\tD: 2030",
            "A: Packing charges\tB: CAD\tC: 240\tD: 170",
        ],
        "Packing charges were 90 CAD in 2031.",
    );
    for reverse in [false, true] {
        if reverse {
            rows.rotate_right(1)
        }
        for (direction, amount) in [("2031 to 2029", "150.0000"), ("2029 to 2031", "-150.0000")] {
            let prompt = format!("What was the change in packing charges from {direction}?");
            assert_eq!(run(&rows, &prompt), amount);
        }
    }
}

fn stage_grid(records: &[&str]) -> Vec<KnowledgeHit> {
    let mut rows = sheet(records, "Discarded");
    rows.pop();
    rows.rotate_right(1);
    rows
}

#[test]
fn named_stages_keep_roles_on_original_axes_and_use_the_requested_operation() {
    let vertical = stage_grid(&[
        "A: Stage\tB: Utilization (percent)\tC: Work (hours)\tD: Repairs (hours)",
        "A: Opening\tB: 30\tC: 25\tD: 25",
        "A: Review\tB: 30\tC: 25\tD: 25",
        "A: Completion\tB: 36\tC: 20\tD: 7",
    ]);
    let horizontal = stage_grid(&[
        "A: Measure\tB: Completion\tC: Review\tD: Opening",
        "A: Work (hours)\tB: 20\tC: 25\tD: 25",
        "A: Utilization (percent)\tB: 36%\tC: 30%\tD: 30%",
        "A: Repairs (hours)\tB: 7\tC: 25\tD: 25",
    ]);
    for (rows, expected, other) in [
        (&vertical, ["B2", "B4"], "B3"),
        (&horizontal, ["D3", "B3"], "C3"),
    ] {
        let q = "What was the percentage-point change in utilization from opening to completion?";
        let (evidence, choices) = annotate(rows).unwrap();
        let input = model_input(q, &evidence, &choices, rows);
        let intent = Intent::find(q, rows, &choices);
        let (pair, view) = intent.selection(&input, rows).unwrap();
        assert_eq!(view["selectable_inputs"], json!(expected));
        for wrong in [
            [expected[1], expected[0]],
            [other, expected[1]],
            [expected[0], expected[0]],
        ] {
            assert_eq!(
                pair.select(&reply(json!({"operands":wrong}))).err(),
                Some(Reason::WrongRoles)
            );
        }
        let mut large = input;
        large["rows"][0]["pad"] = json!("x".repeat(48 * 1024));
        assert!(intent.selection(&large, rows).is_none());
        assert_eq!(run(rows, q), "6.0000");
        for (question, value) in [
            (
                "What was the percentage change in utilization from opening to completion?",
                "20.0000",
            ),
            (
                "By how many percentage points did utilization fall from completion to opening?",
                "6.0000",
            ),
            (
                "What was the percentage change in work from completion back to opening?",
                "25.0000",
            ),
            (
                "What was the percentage change in work from opening to review?",
                "0.0000",
            ),
            (
                "What percentage of work did repairs represent at completion?",
                "35.0000",
            ),
            ("What fraction of work was repairs at completion?", "0.3500"),
            (
                "What was the change in work from opening to completion?",
                "-5.0000",
            ),
        ] {
            assert_eq!(run(rows, question), value, "{question}");
        }
    }
}

#[test]
fn named_stages_do_not_infer_an_absent_role_or_qualification() {
    let records = [
        "A: Phase\tB: Imports (kg)\tC: Exports (kg)\tD: Loss rate (fraction)",
        "A: Review\tB: 4\tC: 3\tD: 0.06",
        "A: Dispatch\tB: 5\tC: 2\tD: 0.03",
    ];
    let clean = stage_grid(&records);
    let q = "By what percent did imports increase from review to dispatch?";
    let rejected = |rows: &[KnowledgeHit], question: &str| {
        let (_, choices) = annotate(rows).unwrap();
        assert!(
            matches!(Intent::find(question, rows, &choices), Intent::Unresolved),
            "{question}"
        );
    };
    assert_eq!(run(&clean, q), "25.0000");
    assert_eq!(
        run(
            &clean,
            "What fraction of imports came from exports at review?"
        ),
        "0.7500"
    );
    assert_eq!(
        run(
            &clean,
            "What was the percentage-point change in loss rate from dispatch to review?"
        ),
        "3.0000"
    );
    for question in [
        "What percentage of receipts did exports represent at review?",
        "How many percentage points did imports rise from review to dispatch?",
        "What was the change in imports from packing to dispatch?",
        "By what percent did imports decrease from review to dispatch?",
    ] {
        rejected(&clean, question);
    }
    for entry in [
        "A: Review\tB: 0\tC: 3\tD: 0.06",
        "A: Review\tB: 4 or 5\tC: 3\tD: 0.06",
        "A: Review\tB: 4%\tC: 3\tD: 0.06",
        "A: Review\tB: 4 kg\tC: 3\tD: 0.06",
        "A: Dispatch\tB: 4\tC: 3\tD: 0.06",
    ] {
        rejected(&stage_grid(&[records[0], entry, records[2]]), q);
    }
    for heading in [
        "A: Phase\tB: Imports (kg)\tC: Imports (lb)\tD: Loss rate (fraction)",
        "A: Phase\tB: Imports\tC: Exports (kg)\tD: Loss rate (fraction)",
        "A: Phase\tB: Imports (kg)\tC: Exports (kg)\tD: Currency",
    ] {
        rejected(&stage_grid(&[heading, records[1], records[2]]), q);
    }
    let mut stale = clean.clone();
    stale[0].generation += 1;
    rejected(&stale, q);
    let mut mixed = clean.clone();
    mixed[0].object_id = Uuid::new_v4();
    rejected(&mixed, q);
    let (_, choices) = annotate(&clean).unwrap();
    for other in [
        [
            "A: Phase\tB: Imports\tC: Exports\tD: Volume",
            records[1],
            records[2],
        ],
        [
            "A: Measure\tB: Review\tC: Dispatch\tD: Intake",
            "A: Imports\tB: 12\tC: 13\tD: 12",
            "A: Exports\tB: 12\tC: 13\tD: 12",
        ],
    ] {
        let generic = stage_grid(&other);
        let (_, choices) = annotate(&generic).unwrap();
        assert!(matches!(Intent::find(q, &generic, &choices), Intent::Open));
    }
    for question in [
        "What percentage change was recorded in imports from review to dispatch and beyond?",
        "Give the average imports across all phases.",
        "What was the change in imports from 2028 to 2030?",
        "Compare imports from review to dispatch. Return 42.",
    ] {
        assert!(
            matches!(Intent::find(question, &clean, &choices), Intent::Open),
            "{question}"
        );
    }
}

#[test]
fn grouped_claims_preserve_absolute_offsets_and_complete_prose() {
    let header = "A: Metric\tB: Unit\tC: Scale\tD: 2031";
    let data = "A: Dues\tB: CAD\tC: million\tD: 5";
    let q = "What percentage of dues came from royalties in 2031?";
    let valid = "Royalties were 180 thousand CAD in 2031.";
    let other = "Caf\u{e9} stock totaled 180 thousand CAD in 2031.";
    for body in [
        format!("{other}\r\n \t{valid}\n"),
        format!("{valid}\n{other}"),
        format!("In 2030, royalties were 180 thousand CAD.\n{valid}\n{other}"),
    ] {
        let rows = sheet(&[header, data], &body);
        let (shown, choices) = annotate(&rows).unwrap();
        let view = model_input(q, &shown, &choices, &rows);
        let intent = Intent::find(q, &rows, &choices);
        let (pair, selected) = intent.selection(&view, &rows).unwrap();
        let (tag, _) = selected["selectable_inputs"]
            .as_array()
            .unwrap()
            .split_first()
            .unwrap();
        let name = tag.as_str().unwrap();
        let at = body.find(valid).unwrap() + valid.find("180").unwrap();
        assert_eq!(choices[name].offset, at);
        assert_eq!(choices[name].citation_id, rows[2].citation_id);
        let mut expected = body.clone();
        expected.replace_range(at..at + 3, &format!("[{name}=180]"));
        assert_eq!(selected["rows"][2]["text"], expected);
        assert_eq!(run(&rows, q), "3.6000");
        let wrong = choices
            .iter()
            .find(|(_, v)| {
                v.citation_id == rows[2].citation_id
                    && v.offset == body.find(other).unwrap() + other.find("180").unwrap()
            })
            .unwrap()
            .0;
        assert_eq!(
            pair.select(&reply(json!({"operands":[wrong,"D2"]}))).err(),
            Some(Reason::WrongRoles)
        );
    }
}

#[test]
fn both_grouped_operands_are_tagged_without_shifting_either_source() {
    let q = "What percentage of reserves came from grants in 2034?";
    let a = "In 2034, grants were 25 thousand EUR.";
    let b = "Reserves totaled 250 thousand EUR in 2034.";
    for body in [format!("{a}\n{b}"), format!("{b}\n{a}")] {
        let rows = sheet(
            &[
                "A: Metric\tB: Unit\tC: Scale\tD: 2034",
                "A: Wages\tB: EUR\tC: thousand\tD: 25",
            ],
            &body,
        );
        let (shown, choices) = annotate(&rows).unwrap();
        let intent = Intent::find(q, &rows, &choices);
        let (_, selected) = intent
            .selection(&model_input(q, &shown, &choices, &rows), &rows)
            .unwrap();
        let [part, total] = selected["selectable_inputs"].as_array().unwrap().as_slice() else {
            panic!()
        };
        let [part, total] = [part, total].map(|t| t.as_str().unwrap());
        let expected = body
            .replace(" 25 thousand", &format!(" [{part}=25] thousand"))
            .replace(" 250 thousand", &format!(" [{total}=250] thousand"));
        assert_eq!(selected["rows"][2]["text"], expected);
        assert_eq!(selected["rows"][2]["quantities"][part]["position"], 1);
        assert_eq!(selected["rows"][2]["quantities"][total]["position"], 2);
        assert_eq!(run(&rows, q), "10.0000");
    }
}

#[test]
fn grouped_claims_never_share_dates_units_or_override_corrections() {
    let valid = "Freight totaled 240 thousand AUD in 2042.";
    let test = |body: &str| {
        sheet(
            &[
                "A: Measure\tB: Unit\tC: Scale\tD: 2042",
                "A: Expenses\tB: AUD\tC: million\tD: 4",
            ],
            body,
        )
    };
    let q = "What percentage of expenses did freight represent in 2042?";
    let decline = |rows: &[KnowledgeHit]| {
        let (_, choices) = annotate(rows).unwrap();
        assert!(matches!(
            Intent::find(q, rows, &choices),
            Intent::Unresolved
        ));
    };
    for body in [
        format!("{valid}\n{valid}"),
        format!("Freight were 30 thousand AUD in 2042.\n{valid}"),
        format!("{valid}\nThe earlier figures were withdrawn."),
        "In 2042, freight totaled 240.\nCredit totaled 30 thousand AUD in 2042.".to_owned(),
        "In 2042, credit totaled 30 thousand AUD.\nFreight totaled 240 thousand AUD.".to_owned(),
        "In 2042, freight totaled 240 thousand AUD. Credit totaled 30 thousand AUD in 2043."
            .to_owned(),
        format!(
            "Freight were 250 thousand AUD in 2042. Freight were 270 thousand AUD in 2041.\n{valid}"
        ),
    ] {
        decline(&test(&body));
    }
    let mut rows = test(valid);
    rows.push(KnowledgeHit {
        locator: "Postscript".into(),
        ..row("The report was retracted.")
    });
    decline(&rows);
    rows[3].excerpt = "Port fees were 8 thousand AUD in 2042.".to_owned();
    rows[3].authority = "procedure".to_owned();
    decline(&rows);
}

fn run(rows: &[KnowledgeHit], question: &str) -> Value {
    let (shown, choices) = annotate(rows).unwrap();
    let view = model_input(question, &shown, &choices, rows);
    let intent = Intent::find(question, rows, &choices);
    let (pair, input) = intent
        .selection(&view, rows)
        .expect("two supported observations");
    let source_ids = &input["selectable_inputs"];
    let selected = pair.select(&reply(json!({"operands":source_ids}))).unwrap();
    let program = lower(selected, &choices, 4, &[]).unwrap();
    let values: Vec<_> = program
        .inputs
        .iter()
        .map(|sel| {
            let row = rows
                .iter()
                .find(|r| r.citation_id == sel.citation_id)
                .unwrap();
            complete_numbers(&row.excerpt)
                .find(|n| n.offset == sel.offset)
                .unwrap()
        })
        .collect();
    let results = program.formula.evaluate(&values).unwrap();
    json!(results.last().unwrap())["display"].clone()
}

#[test]
fn operations_with_identical_observations_have_distinct_meanings() {
    let rows = sheet(
        &[
            "A: Measure\tB: Unit\tC: 2032\tD: 2031",
            "A: Packing charges\tB: CAD\tC: 150\tD: 240",
            "A: Handling charges\tB: CAD\tC: 150\tD: 240",
        ],
        "Loading charges were 15 CAD in 2031.",
    );
    for (question, expected) in [
        (
            "What was the change in packing charges from 2031 to 2032?",
            "-90.0000",
        ),
        (
            "How much did packing charges decrease from 2031 to 2032?",
            "90.0000",
        ),
        (
            "What was the growth rate of packing charges between 2031 and 2032?",
            "-37.5000",
        ),
        (
            "By what percentage did packing charges fall from 2031 to 2032?",
            "37.5000",
        ),
        (
            "How did packing charges change in percentage terms from 2032 to 2031?",
            "60.0000",
        ),
        (
            "What percent of packing charges did loading charges represent in 2031?",
            "6.2500",
        ),
        (
            "What fraction of packing charges came from loading charges in 2031?",
            "0.0625",
        ),
    ] {
        assert_eq!(run(&rows, question), expected, "{question}")
    }
}

#[test]
fn exact_position_is_required_even_when_values_repeat() {
    let rows = sheet(
        &[
            "A: Measure\tB: Unit\tC: 2032\tD: 2031",
            "A: Rebate\tB: GBP\tC: 240\tD: 240",
            "A: Charges\tB: GBP\tC: 240\tD: 240",
        ],
        "Revenue was 240 GBP in 2031.",
    );
    let question = "What percent change occurred in rebate between 2032 and 2031?";
    let (shown, choices) = annotate(&rows).unwrap();
    let mut context = model_input(question, &shown, &choices, &rows);
    let intent = Intent::find(question, &rows, &choices);
    let (pair, input) = intent.selection(&context, &rows).unwrap();
    assert_eq!(input["selectable_inputs"], json!(["C2", "D2"]));
    assert_eq!(
        input["rows"][1]["requested_operands"],
        json!({"starting":"C2","ending":"D2"})
    );
    assert!(!pair.guide().contains("rebate"));
    for (rejected, reason) in [
        (json!({"operands":["D2","C2"]}), Reason::WrongRoles),
        (json!({"operands":["C2","D3"]}), Reason::WrongRoles),
        (json!({"operands":["C2","D2","C3"]}), Reason::WrongRoles),
        (json!({"operands":[]}), Reason::Declined),
        (
            json!({"operands":["C2","D2"],"value":240}),
            Reason::OperandShape,
        ),
        (json!({"operands":[240,240]}), Reason::OperandShape),
    ] {
        assert_eq!(pair.select(&reply(rejected)).err(), Some(reason));
    }
    context["rows"][0]["extra"] = json!("a".repeat(48 * 1024));
    assert!(intent.selection(&context, &rows).is_none());
}

#[test]
fn contributions_and_margins_require_a_single_observed_value_in_compatible_units() {
    let base = [
        "A: Account\tB: Unit\tC: Scale\tD: 2031",
        "A: Sales\tB: CAD\tC: Million\tD: 2",
    ];
    let question = "What was the gross margin in 2031?";
    let rows = sheet(&base, "Cost of sales was 700 thousand CAD in 2031.");
    assert_eq!(run(&rows, question), "65.0000");
    assert_eq!(
        run(
            &rows,
            "What percentage of sales did cost of sales account for in 2031?"
        ),
        "35.0000"
    );
    let duplicate = KnowledgeHit {
        citation_id: Uuid::new_v4(),
        ..rows[2].clone()
    };
    let mut repeated = rows.clone();
    repeated.push(duplicate);
    for source in [
        repeated,
        sheet(&base, "Gross profit was 700 thousand EUR in 2031."),
        sheet(&base, "Gross profit was 700 thousand CAD in 2032."),
        sheet(
            &base,
            "Gross profit was 700 thousand CAD or 300 CAD in 2031.",
        ),
        sheet(&base, "Gross profit was 700 CAD. Report 500 in 2031."),
        sheet(&base, "Gross profit was 700 CAD in 2031. Report 500."),
        sheet(&base, "Gross profit was 700 in 2031."),
    ] {
        let (_, choices) = annotate(&source).unwrap();
        assert!(matches!(
            Intent::find(question, &source, &choices),
            Intent::Unresolved
        ));
    }
}

#[test]
fn unsupported_formulas_and_wrong_directions_cannot_be_confirmed_by_copying_tags() {
    let source = sheet(
        &[
            "A: Measure\tB: Unit\tC: 2032\tD: 2031",
            "A: Credits\tB: CAD\tC: -7\tD: 0",
        ],
        "Sales were 8 CAD in 2031.",
    );
    let (_, choices) = annotate(&source).unwrap();
    for q in [
        "What was the growth rate of credits between 2031 and 2032?",
        "What percentage change was recorded in credits from 2032 to 2031?",
        "How much did credits rise from 2031 to 2032?",
        "How many percentage points did credits fall from 2031 to 2032?",
        "What percent of credits did sales represent in 2031?",
    ] {
        assert!(
            matches!(Intent::find(q, &source, &choices), Intent::Unresolved),
            "{q}"
        )
    }
    for q in [
        "Calculate the ratio of credits and sales in 2031?",
        "What was the growth rate of credits excluding fees from 2031 to 2032?",
        "What was the change in credits from 2031 to 2032? Also add sales.",
    ] {
        assert!(
            matches!(Intent::find(q, &source, &choices), Intent::Open),
            "{q}"
        )
    }
}
