use crate::documents::{files::read_frame, preview};
use openemployee_store::file::{Extraction, Warning};
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

mod provenance;

const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

fn package(document: &str) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, content: &str| {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    };
    add(
        "[Content_Types].xml",
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
        <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
        <Default Extension="xml" ContentType="application/xml"/>
        <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
        </Types>"#,
    );
    add(
        "_rels/.rels",
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
        </Relationships>"#,
    );
    add("word/document.xml", document);
    zip.finish().unwrap().into_inner()
}

fn word(body: &str) -> Vec<u8> {
    package(&format!(
        r#"<w:document xmlns:w="{WORD}"><w:body>{body}<w:sectPr/></w:body></w:document>"#
    ))
}

fn extract(bytes: &[u8]) -> anyhow::Result<Extraction> {
    let mut wire = b"OEF1\x04docx".to_vec();
    wire.extend_from_slice(bytes);
    Ok(serde_json::from_slice(&read_frame(&wire)?)?)
}

#[test]
fn word_coordinates_count_blank_paragraphs_and_physical_table_cells() {
    let bytes = word(
        r#"
        <w:p/><w:p><w:r><w:t>Delivery</w:t><w:tab/><w:t>May</w:t><w:br/><w:t>42</w:t></w:r></w:p>
        <w:tbl><w:tblGrid><w:gridCol/><w:gridCol/><w:gridCol/></w:tblGrid>
            <w:tr><w:tc><w:p/></w:tc><w:tc><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr>
            <w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p/></w:tc>
                <w:tc><w:p/><w:p><w:r><w:t>42</w:t></w:r></w:p></w:tc></w:tr>
        </w:tbl>
        <w:p><w:r><w:t>42</w:t></w:r></w:p>"#,
    );
    let extraction = extract(&bytes).unwrap();
    assert_eq!(
        extraction
            .records
            .iter()
            .map(|f| (f.locator.as_str(), f.text.as_str()))
            .collect::<Vec<_>>(),
        [
            ("Body / paragraph 2", "Delivery\tMay\n42"),
            ("Table 1 / row 2 / cell 2 / paragraph 2", "42"),
            ("Body / paragraph 3", "42"),
        ]
    );
    assert!(extraction.warnings.is_empty());
    assert_eq!(
        preview("booking.docx", &bytes).unwrap(),
        "Delivery\tMay\n42\n42\n42"
    );
}

#[test]
fn omitted_revisions_text_boxes_and_foreign_text_cannot_become_evidence() {
    let bytes = word(
        r#"
       <w:p><w:r><w:t>Approved</w:t></w:r>
         <w:del><w:r><w:delText>PRIVATE</w:delText></w:r></w:del>
         <w:moveFrom><w:r><w:t>PRIVATE moved</w:t></w:r></w:moveFrom>
         <w:r><w:rPr><w:vanish/></w:rPr><w:t>PRIVATE hidden</w:t></w:r>
         <w:r><w:drawing><w:txbxContent><w:p><w:r><w:t>PRIVATE text box</w:t></w:r></w:p></w:txbxContent></w:drawing></w:r>
         <w:r><t xmlns="urn:foreign">PRIVATE foreign</t></w:r>
       </w:p>
       <w:tbl><w:tr><w:trPr><w:del w:id="1"/></w:trPr><w:tc><w:p><w:r><w:t>PRIVATE row</w:t></w:r></w:p></w:tc></w:tr>
         <w:tr><w:tc><w:p><w:r><w:rPr><w:vanish w:val="0"/></w:rPr><w:t>Final</w:t></w:r></w:p>
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>PRIVATE nested</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p/></w:tc></w:tr></w:tbl>"#,
    );
    let extraction = extract(&bytes).unwrap();
    assert!(
        !serde_json::to_string(&extraction)
            .unwrap()
            .contains("PRIVATE")
    );
    assert_eq!(extraction.records.len(), 2);
    assert_eq!(
        extraction.records[1].locator,
        "Table 1 / row 2 / cell 1 / paragraph 1"
    );
    assert_eq!(extraction.warnings, [Warning::UnsupportedPart]);
    assert_eq!(preview("booking.docx", &bytes).unwrap(), "Approved\nFinal");
}

#[test]
fn multi_paragraph_fields_are_not_evidence_and_unbalanced_fields_fail_closed() {
    let begin = r#"<w:p><w:r><w:t>Estimate</w:t><w:fldChar w:fldCharType="begin"/><w:instrText>formula</w:instrText><w:fldChar w:fldCharType="separate"/><w:t>PRIVATE cached</w:t></w:r></w:p>"#;
    let end = r#"<w:p><w:r><w:t>PRIVATE balance</w:t><w:fldChar w:fldCharType="end"/><w:t>Reviewed</w:t></w:r></w:p>"#;
    let bytes = word(&format!("{begin}{end}"));
    let extraction = extract(&bytes).unwrap();
    assert_eq!(extraction.records.len(), 2);
    assert_eq!(extraction.records[0].text, "Estimate");
    assert_eq!(extraction.records[1].text, "Reviewed");
    assert_eq!(extraction.warnings, [Warning::UnsupportedPart]);
    assert_eq!(
        preview("budget.docx", &bytes).unwrap(),
        "Estimate\nReviewed"
    );
    for malformed in [
        word(begin),
        word(end),
        package(&format!(
            r#"<w:document xmlns:w="{WORD}"><w:body/><w:body/></w:document>"#
        )),
    ] {
        assert!(extract(&malformed).is_err());
        assert!(preview("budget.docx", &malformed).is_err());
    }
}
