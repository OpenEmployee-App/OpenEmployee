//! Inert, bounded text projections. No files are unpacked to disk.
use std::io::{Cursor, Read};

use anyhow::ensure;
use roxmltree::{Document, ParsingOptions};
use zip::ZipArchive;

mod docx;
pub(crate) mod files;
pub(crate) mod pdf;
mod xlsx;

const LIMIT: usize = 48_000;
const XML_LIMIT: usize = 2 * 1024 * 1024;
type Archive<'a> = ZipArchive<Cursor<&'a [u8]>>;

#[derive(Default)]
struct Text {
    value: String,
    truncated: bool,
}

impl Text {
    fn push(&mut self, s: &str) {
        if self.truncated {
            return;
        }
        let end = s.floor_char_boundary(s.len().min(LIMIT - self.value.len()));
        self.value.push_str(&s[..end]);
        self.truncated = end < s.len();
    }

    fn finish(mut self) -> String {
        if self.truncated {
            self.value.push_str("\n\n[Preview truncated]");
        }
        self.value
    }
}

fn xml(text: &str) -> anyhow::Result<Document<'_>> {
    Ok(Document::parse_with_options(
        text,
        ParsingOptions {
            nodes_limit: 50_000,
            allow_dtd: false,
            ..Default::default()
        },
    )?)
}

fn part(archive: &mut Archive<'_>, name: &str) -> anyhow::Result<String> {
    let file = archive.by_name(name)?;
    ensure!(
        file.is_file() && !file.encrypted() && file.size() <= XML_LIMIT as u64,
        "unsupported document part"
    );
    let mut text = String::new();
    file.take((XML_LIMIT + 1) as u64)
        .read_to_string(&mut text)?;
    ensure!(text.len() <= XML_LIMIT, "oversized document part");
    Ok(text)
}

fn csv(bytes: &[u8], out: &mut Text) -> anyhow::Result<()> {
    ensure!(bytes.len() <= XML_LIMIT, "CSV too large");
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .from_reader(bytes);
    for row in reader.records() {
        let row = row?;
        ensure!(row.len() <= 256, "too many columns");
        for (i, value) in row.iter().enumerate() {
            if i > 0 {
                out.push("\t");
            }
            out.push(&value.replace(['\t', '\r', '\n'], " "));
        }
        out.push("\n");
        if out.truncated {
            break;
        }
    }
    Ok(())
}

pub fn preview(label: &str, bytes: &[u8]) -> anyhow::Result<String> {
    let mut out = Text::default();
    let suffix = label
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match suffix.as_str() {
        "pdf" => pdf::extract(bytes, &mut out)?,
        "xlsx" | "docx" => {
            ensure!(bytes.len() <= 4 * 1024 * 1024, "document too large");
            let mut archive = Archive::new(Cursor::new(bytes))?;
            ensure!(
                archive.len() <= 256
                    && archive
                        .decompressed_size()
                        .is_some_and(|size| size <= 16 * 1024 * 1024)
                    && !archive.has_overlapping_files()?,
                "archive exceeds preview limits"
            );
            if suffix == "docx" {
                docx::read(&mut archive, &mut out)?;
            } else {
                xlsx::read(&mut archive, 16, &mut out)?;
            }
        }
        "csv" => csv(bytes, &mut out)?,
        _ => {
            ensure!(!bytes.contains(&0), "binary data");
            out.push(std::str::from_utf8(bytes)?);
        }
    }
    Ok(out.finish())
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
        for (name, text) in parts {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn preview_office_and_csv_as_bounded_inert_text() {
        let word = archive(&[(
            "word/document.xml",
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Review &amp; sign</w:t></w:r></w:p><w:p><w:r><w:instrText>ignored</w:instrText><w:t>Second</w:t></w:r></w:p></w:body></w:document>"#,
        )]);
        assert_eq!(
            preview("summary.docx", &word).unwrap(),
            "Review & sign\nSecond"
        );
        let fields = b"name,notes\r\n\"Rice, Inc.\",\"two\nlines\"\r\n";
        assert_eq!(
            preview("names.CSV", fields).unwrap(),
            "name\tnotes\nRice, Inc.\ttwo lines\n"
        );
        let body = "x".repeat(LIMIT - 1) + "\u{1f44b}";
        assert!(
            preview("memo.txt", body.as_bytes())
                .unwrap()
                .ends_with("[Preview truncated]")
        );
        for invalid in [
            "<!DOCTYPE x [<!ENTITY e 'x'>]><x>&e;</x>",
            &"a".repeat(XML_LIMIT + 1),
        ] {
            assert!(preview("bad.docx", &archive(&[("word/document.xml", invalid)])).is_err());
        }
    }

    #[test]
    fn workbook_uses_local_sheet_links_and_omits_hidden_content_and_formula_values() {
        let build = |link: &str| {
            archive(&[
                (
                    "xl/workbook.xml",
                    r#"<workbook xmlns:r="urn:relationships"><sheets><sheet name="Private" r:id="1" state="veryHidden"/><sheet name="Accounts" r:id="2"/></sheets></workbook>"#,
                ),
                ("xl/_rels/workbook.xml.rels", link),
                (
                    "xl/sharedStrings.xml",
                    "<sst><si><r><t>Q</t></r><r><t>1</t></r></si></sst>",
                ),
                (
                    "xl/worksheets/renamed.xml",
                    r#"<worksheet><sheetData><row hidden="1"><c r="A1"><v>hidden</v></c></row><row><c r="A2" t="s"><v>0</v></c><c r="C2"><v>40</v></c><c r="D2"><f>formula()</f><v>private</v></c></row></sheetData></worksheet>"#,
                ),
            ])
        };
        let data = build(
            r#"<Relationships><Relationship Id="2" Target="/xl/worksheets/renamed.xml"/></Relationships>"#,
        );
        assert_eq!(
            preview("book.xlsx", &data).unwrap(),
            "[Sheet: Accounts]\nA2: Q1\tC2: 40\tD2: [formula]\t\n"
        );
        let external = build(
            r#"<Relationships><Relationship Id="2" Target="worksheets/renamed.xml" TargetMode="External"/></Relationships>"#,
        );
        assert!(preview("book.xlsx", &external).is_err());
    }
}
