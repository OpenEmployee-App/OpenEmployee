use super::*;

#[test]
fn only_an_unambiguous_instruction_to_copy_requested_fields_is_literal() {
    let request = |question: &str| {
        parse(&json!({"research_brief":{
            "question":question, "fields":["floor","room_count","access","building"],
            "field_specs":{"building":{"kind":"text","support":"verbatim"},
                "access":{"kind":"text","description":"Explain badge restrictions."}}
        }}))
        .unwrap()
    };
    for question in [
        "Copy the requested fields from record PL-33.",
        "Transcribe requested values from PL-33",
        "Copy floor, room count, access, and building from the record PL-33.",
    ] {
        let req = request(question);
        let copy = CopyFields::requested(&req).unwrap();
        assert_eq!(copy.id, "PL-33");
        assert_eq!(
            copy.names.values().copied().collect::<Vec<_>>(),
            ["floor", "room_count"]
        );
    }
    for other in [
        "Copy floor from PL-33.",
        "Do not copy the requested fields from PL-33.",
        "Copy the requested fields from PL-33 then translate.",
        "Copy the requested fields from PL-33 and PL-34.",
        "Copy the requested fields from https://example.org/PL-33.",
        "Compute the requested values from PL-33.",
        "Copy the requested fields from the newest record.",
    ] {
        assert!(CopyFields::requested(&request(other)).is_none(), "{other}");
    }
    let ambiguous = parse(&json!({"research_brief":{
        "question":"Copy requested fields from PL-33", "fields":["entry_time","entry-time"]
    }}))
    .unwrap();
    assert!(CopyFields::requested(&ambiguous).is_none());
}

#[test]
fn a_mention_or_nested_record_cannot_select_the_source() {
    for text in [
        "Name: PL-33\nFloor: 3",
        "ID: PL-331\nFloor: 3",
        "ID: pl-33\nFloor: 3",
        "Record ID: PL-33\nRecord: PL-33\nFloor: 3",
        "ID: PL-33\nPrevious:\n Floor: 3",
        "ID: PL-33\nPrevious\nFloor: 3",
        "ID: PL-33\nFloor: 3\u{2028}Floor: 1",
    ] {
        assert!(form(text, "PL-33").is_none(), "{text}");
    }
    let cells = form(
        "Floor: 5\r\nRecord ID: PL-33\r\nroom_count: 4\r\nRoom count: 4",
        "PL-33",
    )
    .unwrap();
    assert_eq!(cells["room count"], None);
    assert_eq!(cells["floor"], Some("5"));
}

#[test]
fn matching_table_row_preserves_complete_cell_boundaries() {
    for sep in [" | ", "\t"] {
        let record = [
            ["Record ID", "Legal name", "Segment", "Start"],
            ["RA-216", "South Lake", "North", "08:15"],
            ["RA-261", "South Lake North", "West", "09:08"],
        ]
        .map(|row| row.join(sep))
        .join("\r\n");
        let cells = form(&record, "RA-261").unwrap();
        assert_eq!(cells["legal name"], Some("South Lake North"));
        assert_eq!(cells["segment"], Some("West"));
        assert_eq!(cells["start"], Some("09:08"));
        assert!(form(&record, "RA-26").is_none());
        assert!(form(&record, "ra-261").is_none());
    }
}

#[test]
fn a_malformed_or_ambiguous_register_cannot_supply_a_cell() {
    for text in [
        "ID | Name\nRA-261 | One\nRA-261 | Two",
        "ID | Site-Code | site_code\nRA-261 | North | South",
        "ID | Name | Record ID\nRA-261 | North | RA-216",
        "Name | ID\nNorth | RA-261",
        "ID | Name\nRA-261 | North | Label",
        "ID | Name\nRA-261 | North\nsubtotal",
        "ID | Name\nRA-261 | North\nRA-216\tSouth",
        "ID | Name\nRA-261 | North\u{2028}RA-216 | South",
        "ID | Name\nRA-261 | North\nRA-216 | South\tSector",
        "ID | Name\nRA-261 | \"North\nRA-216 | South\"",
        "ID | Name\nRA-261 | North\nContinuation | South",
        "ID | Name\nRA-261A | North",
        "ID | Name\nEX-102 | RA-261",
        "ID | Name\nRA-261 | North\n\nID | Name\nRA-261 | South",
    ] {
        assert!(form(text, "RA-261").is_none(), "{text}");
    }
}

#[test]
fn register_limits_apply_even_when_the_target_is_first() {
    let mut rows = String::from("ID\tDepot");
    for index in 1..=128 {
        rows.push_str(&format!("\nRA-{index}\tNorth"));
    }
    assert_eq!(form(&rows, "RA-1").unwrap()["depot"], Some("North"));
    rows.push_str("\nRA-129\tSouth");
    assert!(form(&rows, "RA-1").is_none());

    let mut header = String::from("Record");
    let mut row = String::from("RA-1");
    for index in 1..64 {
        header.push_str(&format!("|Column {index}"));
        row.push_str("|A");
    }
    assert_eq!(
        form(&format!("{header}\n{row}"), "RA-1").unwrap()["column 63"],
        Some("A")
    );
    assert!(form(&format!("{header}|Next\n{row}|Last"), "RA-1").is_none());
}

#[test]
fn compare_complete_cells_without_rounding_or_changing_units() {
    for (printed, claim) in [
        ("East wing", json!("East wing")),
        ("08:15", json!("08:15")),
        ("YES", json!(true)),
        ("False", json!(false)),
        ("0.00", json!(0)),
        ("(1,500.5)", json!(-1500.5)),
        ("12.5%", json!(0.125)),
    ] {
        assert!(agrees(printed, &claim, &mut None), "{printed}");
    }
    for (printed, claim) in [
        ("East wing", json!("East")),
        ("08:15", json!(15)),
        ("never", json!(false)),
        ("0.0000000000000000001", json!(0)),
        ("5-8", json!(5)),
        ("6 seats", json!(6)),
        ("$0.20", json!(20)),
        ("15%", json!(15)),
        ("F-100", json!(100)),
    ] {
        assert!(!agrees(printed, &claim, &mut None), "{printed}");
    }
    let mut marks = None;
    assert!(agrees("$0.04", &json!(0.04), &mut marks));
    assert!(agrees("$0.040", &json!(0.04), &mut marks));
    assert!(!agrees("4%", &json!(0.04), &mut marks));
}
