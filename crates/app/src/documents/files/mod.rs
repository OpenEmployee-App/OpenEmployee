//! Untrusted bytes are processed in the restricted reader. The host accepts
//! only bounded records with explicit locators and extraction warnings.
use anyhow::{Context, ensure};
use openemployee_store::file::{Extraction, Fragment, MAX_BYTES, Method, Warning};
use std::io::{Cursor, Read};

mod media;
mod office;
mod process;
pub(crate) mod samples;
mod structured;

pub(crate) const FORMATS: &[&str] = &[
    "txt", "md", "csv", "tsv", "json", "jsonl", "html", "htm", "eml", "docx", "xlsx", "pptx",
    "odt", "ods", "odp", "pdf", "png", "jpeg", "jpg", "tif", "tiff", "wav", "mp3", "flac", "ogg",
];
pub(crate) use openemployee_domain::calculation::table_cells;
pub(crate) use process::{extract, read_frame, run_cli};

#[derive(Default)]
struct Records {
    result: Extraction,
    bytes: usize,
    full: bool,
}

impl Records {
    fn warn(&mut self, warning: Warning) {
        if !self.result.warnings.contains(&warning) {
            self.result.warnings.push(warning)
        }
    }
    fn push(&mut self, mut fragment: Fragment) {
        if self.full || fragment.text.trim().is_empty() {
            return;
        }
        if self.result.records.len() >= 2048 {
            self.warn(Warning::RecordLimit);
            self.full = true;
            return;
        }
        if fragment.locator.len() > 512 {
            fragment
                .locator
                .truncate(fragment.locator.floor_char_boundary(512));
            self.warn(Warning::TextLimit);
        }
        // Whitespace is significant inside a JSON field name.
        if fragment.json.is_none() {
            fragment.locator = fragment
                .locator
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
        }
        if self.bytes + fragment.text.len() > 1024 * 1024 {
            fragment
                .text
                .truncate(fragment.text.floor_char_boundary(1024 * 1024 - self.bytes));
            self.warn(Warning::TextLimit);
            self.full = true;
        }
        if !fragment.text.trim().is_empty() {
            self.bytes += fragment.text.len();
            self.result.records.push(fragment);
        }
    }
    fn text(&mut self, method: Method, locator: String, text: String) {
        self.push(Fragment::new(method, locator, text))
    }
}

fn project(format: &str, bytes: &[u8]) -> anyhow::Result<Extraction> {
    ensure!((1..=MAX_BYTES).contains(&bytes.len()) && FORMATS.contains(&format));
    let mut records = Records::default();
    match format {
        "pdf" => media::pdf(bytes, &mut records)?,
        "png" | "jpeg" | "jpg" | "tif" | "tiff" => media::ocr(format, bytes, None, &mut records)?,
        "wav" | "mp3" | "flac" | "ogg" => media::audio(format, bytes, &mut records)?,
        "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" => {
            office::read(format, bytes, &mut records)?
        }
        _ => structured::read(format, bytes, &mut records)?,
    }
    records.result.validate()?;
    Ok(records.result)
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn archive(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, body) in parts {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn structured_records_keep_paths_and_exclude_non_content() {
        let data = project("json", br#"{"visits":[{"a/b":42}]}"#).unwrap();
        assert_eq!(data.records[0].locator, "$/visits/0/a~1b");
        let lines = project("jsonl", b"{\"station\":1}\n{\"station\":2}").unwrap();
        assert_eq!(lines.records[1].locator, "Line 2 / $/station");
        let md = project("md", b"# Clause 14\n\nDue on receipt.").unwrap();
        assert_eq!(md.records[1].locator, "Line 3 / Clause 14");
        let tsv = project("tsv", b"Item\tTotal\nA\t25").unwrap();
        assert_eq!(tsv.records[1].text, "A: A\tB: 25");
        let csv = project("csv", b"name,notes\n\"Sun, Inc\",\"one\ntwo\"").unwrap();
        assert!(csv.records[1].text.contains("one\ntwo"));
        let web=project("html",br#"<h1>Policy</h1><script>private</script><p hidden>private</p><p>Send signed terms.</p>"#).unwrap();
        assert_eq!(web.records.len(), 2);
        assert_eq!(web.records[1].text, "Send signed terms.");
        assert!(web.records[1].locator.contains("Policy"));
        let mail=project("eml",b"Subject: Delivery\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nTime=3A noon\r\n--x\r\nContent-Disposition: attachment\r\n\r\nprivate\r\n--x--").unwrap();
        assert_eq!(mail.records.len(), 2);
        assert_eq!(mail.records[1].text.trim(), "Time: noon");
        assert_eq!(mail.warnings, [Warning::ExcludedAttachment]);
        assert!(project("txt", b"binary\0data").is_err());
        let long = project("txt", "Line\n".repeat(2049).as_bytes()).unwrap();
        assert_eq!(long.records.len(), 2048);
        assert_eq!(long.warnings, [Warning::RecordLimit]);
    }

    #[test]
    fn office_input_preserves_coordinates_without_running_or_revealing_formulas() {
        let workbook = |target: &str| {
            archive(&[
                (
                    "xl/workbook.xml",
                    r#"<workbook xmlns:r="urn:rel"><sheet name="Sales" r:id="s"/></workbook>"#,
                ),
                (
                    "xl/_rels/workbook.xml.rels",
                    &format!(
                        r#"<Relationships><Relationship Id="s" Target="{target}"/></Relationships>"#
                    ),
                ),
                (
                    "xl/worksheets/sheet1.xml",
                    r#"<worksheet><cols><col min="2" max="2" hidden="1"/></cols><sheetData><row><c r="A1"><v>34</v></c><c r="B1"><v>hidden</v></c><c r="C1"><f>remote()</f><v>private</v></c></row></sheetData></worksheet>"#,
                ),
            ])
        };
        let rows = project("xlsx", &workbook("worksheets/sheet1.xml")).unwrap();
        assert_eq!(rows.records.len(), 1);
        assert_eq!(rows.records[0].locator, "Sales!A1");
        assert_eq!(
            rows.warnings,
            [Warning::UnsupportedPart, Warning::SkippedFormula]
        );
        assert!(project("xlsx", &workbook("https://example.invalid/sheet1.xml")).is_err());
        let doc = project(
            "docx",
            &archive(&[(
                "word/document.xml",
                r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Yes</w:t></w:r><w:del><w:r><w:delText>hidden</w:delText></w:r></w:del></w:p></w:body></w:document>"#,
            )]),
        )
        .unwrap();
        assert_eq!(doc.records[0].text, "Yes");
        // A loose slide part does not establish deck membership or order.
        let slides = project(
            "pptx",
            &archive(&[("ppt/slides/slide2.xml", "<sld><p><t>Budget</t></p></sld>")]),
        );
        assert!(slides.is_err());
        for kind in ["odt", "odp"] {
            assert!(
                project(
                    kind,
                    &archive(&[(
                        "content.xml",
                        "<doc><body><p>Unverified body</p></body></doc>"
                    )])
                )
                .is_err()
            );
        }
    }
}
