use super::*;

fn line(first: &KnowledgeHit, number: usize, values: &str) -> KnowledgeHit {
    KnowledgeHit {
        citation_id: Uuid::new_v4(),
        locator: format!("Row {number} / A:C"),
        excerpt: values.to_owned(),
        ..first.clone()
    }
}

fn input(rows: &[KnowledgeHit], question: &str) -> (Value, Choices) {
    let (shown, choices) = annotate(rows).unwrap();
    (model_input(question, &shown, &choices, rows), choices)
}

fn plan(formula: Value, choices: &Choices) -> Specification {
    let content = json!({"formula":formula}).to_string();
    decode(
        json!({"choices":[{"message":{"content":content}}]}),
        choices,
        4,
        &[],
    )
    .unwrap()
}

#[test]
fn relative_change_keeps_equal_baseline_cells_distinct() {
    let header = line(&row(""), 1, "A: Depot\tB: Allocated\tC: Shipped");
    let start = line(&header, 2, "A: Malm\u{f6} east\tB: 84\tC: 84");
    let end = line(&header, 8, "A: Malm\u{f6} west\tB: 95\tC: 105");
    let rows = [end, header, start];
    let (request, choices) = input(&rows, "Relative change in shipped units from east to west?");
    assert_eq!(
        request["first_row_by_input"],
        json!({
            "B2":"Allocated","C2":"Shipped","B8":"Allocated","C8":"Shipped"
        })
    );
    let mut suggestion = plan(json!("(C8-C2)/C2"), &choices);
    suggestion.include_columns(&rows);
    assert_eq!(suggestion.column_rows, [rows[1].citation_id]);
    assert_eq!(
        suggestion.inputs[1].offset,
        rows[2].excerpt.rfind("84").unwrap()
    );
    assert_ne!(suggestion.inputs[1], choices["B2"]);
    let selected = suggestion
        .inputs
        .iter()
        .map(|input| {
            let source = rows
                .iter()
                .find(|r| r.citation_id == input.citation_id)
                .unwrap();
            numbers(&source.excerpt)
                .into_iter()
                .find(|n| n.offset == input.offset)
                .unwrap()
        })
        .collect::<Vec<_>>();
    let proof = suggestion.formula.evaluate(&selected).unwrap();
    assert_eq!(
        serde_json::to_value(proof.last().unwrap()).unwrap()["display"],
        "0.2500"
    );
}

#[test]
fn opposite_column_orders_and_mixed_roles_keep_distinct_input_names() {
    let a = line(&row(""), 1, "A: Lot\tB: Units\tC: Price");
    let b = line(&row(""), 1, "A: Lot\tB: Price\tC: Units");
    let first = line(&a, 3, "A: Plum\tB: 9\tC: 1.50");
    let last = line(&b, 3, "A: Pear\tB: 2.50\tC: 6");
    let rows = [a, first, b, last];
    let (request, choices) = input(&rows, "Total invoice value across the two lots?");
    assert_eq!(
        request["first_row_by_input"],
        json!({
            "T1.B3":"Units","T1.C3":"Price","T2.B3":"Price","T2.C3":"Units"
        })
    );
    let mut suggestion = plan(json!("T1.B3*T1.C3+T2.C3*T2.B3"), &choices);
    suggestion.include_columns(&rows);
    assert_eq!(suggestion.column_rows.len(), 2);
    assert_eq!(suggestion.inputs[2], choices["T2.C3"]);
    assert_eq!(suggestion.inputs[3], choices["T2.B3"]);
    assert!(plan(Value::Null, &choices).formula.steps.is_empty());
}

#[test]
fn tags_in_one_cell_are_not_mistaken_for_separate_columns() {
    let header = line(&row(""), 1, "A: Route\tB: Cargo counts\tC: Fuel");
    let cargo = line(&header, 3, "A: Bay\tB: 17 out and 2 back\tC: 31");
    let (request, choices) = input(&[header.clone(), cargo], "Fuel per outbound crate?");
    assert_eq!(
        request["first_row_by_input"],
        json!({"v0":"Cargo counts","v1":"Cargo counts","C3":"Fuel"})
    );
    assert!(!choices.contains_key("B3"));
    let one = line(&header, 3, "A: Bay\tB: 17 out and 2 back\tC: pending");
    let (request, _) = input(&[header, one], "Fuel per outbound crate?");
    assert!(request.get("first_row_by_input").is_none());
}

#[test]
fn hints_require_an_intact_first_row_from_this_revision_and_grant() {
    let header = line(&row(""), 1, "A: Depot\tB: Proposed\tC: Invoiced");
    let entry = line(&header, 5, "A: Harbor\tB: 90\tC: 74");
    for n in 0..6 {
        let mut other = header.clone();
        match n {
            0 => other.source_revision = "retired".into(),
            1 => other.revision += 1,
            2 => other.binding = Uuid::new_v4(),
            3 => other.generation += 1,
            4 => other.object_id = Uuid::new_v4(),
            _ => other.excerpt = "A: Depot\tB: Proposed".into(),
        }
        let (request, _) = input(&[other, entry.clone()], "Which amount was invoiced?");
        assert!(request.get("first_row_by_input").is_none());
    }
    let (ambiguous, _) = input(
        &[
            header.clone(),
            line(&header, 1, &header.excerpt),
            entry.clone(),
        ],
        "Charges?",
    );
    assert!(ambiguous.get("first_row_by_input").is_none());
    let (missing, _) = input(&[entry], "Charges?");
    assert!(missing.get("first_row_by_input").is_none());
}

#[test]
fn optional_column_context_never_crowds_out_a_mixed_source_or_selectable_names() {
    let header = line(&row(""), 1, "A: Cycle\tB: Invoice\tC: Refund");
    let detail = line(&header, 4, "A: June\tB: 40\tC: 7");
    let mut note = row("Additional handling fee 15.");
    note.locator = "Invoice notes".into();
    let rows = [header, detail, note];
    let (mut shown, choices) = annotate(&rows).unwrap();
    let question = "Total due after refund plus fee?";
    let mut base = model_input(question, &shown, &choices, &rows);
    assert_eq!(
        base["first_row_by_input"],
        json!({"B4":"Invoice","C4":"Refund"})
    );
    assert_eq!(base["selectable_inputs"], json!(["B4", "C4", "v2"]));
    base.as_object_mut().unwrap().remove("first_row_by_input");
    shown[2]["padding"] = json!("x".repeat(48 * 1024 - base.to_string().len() - 20));
    base["rows"] = json!(shown);
    assert_eq!(model_input(question, &shown, &choices, &rows), base);
}
