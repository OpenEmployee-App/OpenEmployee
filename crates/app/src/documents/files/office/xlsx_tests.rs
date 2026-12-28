use crate::documents::{
    files::{Method, Warning, project},
    preview,
};
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

mod provenance;

fn book(sheets: &[(&str, &str)]) -> Vec<u8> {
    book_with_strings(sheets, None)
}

fn book_with_strings(sheets: &[(&str, &str)], strings: Option<&str>) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, body: &str| {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    };
    let mut workbook = String::from(
        r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>"#,
    );
    let mut rels = String::from(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for (index, (title, body)) in sheets.iter().enumerate() {
        let id = index + 1;
        workbook.push_str(&format!(
            r#"<sheet name="{title}" sheetId="{id}" r:id="r{id}"/>"#
        ));
        rels.push_str(&format!(r#"<Relationship Id="r{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{id}.xml"/>"#));
        add(
            &format!("xl/worksheets/sheet{id}.xml"),
            &format!(
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{body}</worksheet>"#
            ),
        );
    }
    workbook.push_str("</sheets></workbook>");
    rels.push_str("</Relationships>");
    add("xl/workbook.xml", &workbook);
    add("xl/_rels/workbook.xml.rels", &rels);
    if let Some(table) = strings {
        add("xl/sharedStrings.xml", table);
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn shared_string_indices_exclude_extensions_and_refuse_ambiguous_tables() {
    let make = |items: &str, index: usize| {
        let data = format!(
            r#"<sheetData><row r="1"><c r="A1" t="s"><v>{index}</v></c></row></sheetData>"#
        );
        book_with_strings(
            &[("Dock", &data)],
            Some(&format!(
                r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{items}</sst>"#
            )),
        )
    };
    let first = "<si><t>Pending</t></si>";
    let second = "<si><r><t>Dis</t></r><r><t>patched</t></r></si>";
    let extra = r#"<extLst><ext uri="fixture"><si><t>Metadata</t></si></ext></extLst>"#;
    let valid = format!("{first}{second}{extra}");
    let bytes = make(&valid, 1);
    let visible = project("xlsx", &bytes).unwrap();
    assert_eq!(visible.records.len(), 1);
    assert_eq!(visible.records[0].text, "Dispatched");
    assert!(
        preview("dock.xlsx", &bytes)
            .unwrap()
            .contains("A1: Dispatched")
    );
    for bytes in [
        make(&valid, 2),
        make(&format!("{first}{extra}{second}"), 1),
        make(&format!("{first}<wrapper>{first}</wrapper>{second}"), 1),
    ] {
        assert!(project("xlsx", &bytes).is_err());
        assert!(preview("dock.xlsx", &bytes).is_err());
    }
}

fn partial() -> Vec<u8> {
    book(&[(
        "Dock",
        r#"<cols><col min="2" max="3" hidden="true"/></cols>
        <sheetData><row r="7">
        <c r="A7"><v>42</v></c><c r="B7"><v>85421</v></c>
        <c r="D7"><f t="array" ref="D7:E8">SAMPLE()</f><v>17360</v></c>
        <c r="E7"><v>17361</v></c></row>
        <row r="8"><c r="D8"><v>17362</v></c><c r="E8"><v>17363</v></c><c r="F8"><v>42</v></c></row>
        <row r="9" hidden="1"><c r="A9"><v>74462</v></c></row>
        </sheetData><extLst><ext><c r="G10"><v>55222</v></c></ext></extLst>"#,
    )])
}

#[test]
fn cached_array_followers_and_non_grid_nodes_are_not_evidence() {
    let extraction = project("xlsx", &partial()).unwrap();
    assert_eq!(
        extraction
            .records
            .iter()
            .map(|r| (r.locator.as_str(), r.text.as_str()))
            .collect::<Vec<_>>(),
        [("Dock!A7", "42"), ("Dock!F8", "42")]
    );
    assert!(extraction.records.iter().all(|r| r.method == Method::Table));
    assert!(extraction.warnings.contains(&Warning::SkippedFormula));
    assert!(extraction.warnings.contains(&Warning::UnsupportedPart));
}

#[test]
fn preview_respects_the_same_hidden_columns_and_array_ranges() {
    let text = preview("shipment.xlsx", &partial()).unwrap();
    assert!(text.contains("A7: 42") && text.contains("F8: 42"));
    for value in [
        "85421", "17360", "17361", "17362", "17363", "74462", "55222",
    ] {
        assert!(
            !text.contains(value),
            "unexpected cached or hidden value: {value}"
        );
    }
}

#[test]
fn two_values_cannot_share_an_ambiguous_sheet_or_cell_address() {
    let data = r#"<sheetData><row r="1"><c r="A1"><v>42</v></c></row></sheetData>"#;
    for sheets in [
        vec![("Note", data), ("note", data)],
        vec![("East Bay", data), ("East  Bay", data)],
    ] {
        assert!(project("xlsx", &book(&sheets)).is_err());
    }
    for cells in [
        r#"<c r="A1"><v>42</v></c><c r="A1"><v>17</v></c>"#,
        r#"<c r="A2"><v>42</v></c>"#,
        r#"<c r="A01"><v>42</v></c>"#,
        r#"<c r="A+1"><v>42</v></c>"#,
    ] {
        let data = format!(r#"<sheetData><row r="1">{cells}</row></sheetData>"#);
        assert!(
            project("xlsx", &book(&[("Dock", &data)])).is_err(),
            "{cells}"
        );
    }
}
