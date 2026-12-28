use super::*;
use crate::documents::files::project;
use std::io::Write;
use zip::{ZipWriter, write::SimpleFileOptions};

const P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn fixture(change: (&str, &str)) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let mut found = false;
    let mut put = |name: &str, content: String| {
        let content = if !found && !change.0.is_empty() && content.contains(change.0) {
            found = true;
            content.replacen(change.0, change.1, 1)
        } else {
            content
        };
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    };
    put(
        "_rels/.rels",
        format!(
            r#"<Relationships xmlns="{PACKAGE}"><Relationship Id="root" Type="{R}/officeDocument" Target="ppt/presentation.xml"/></Relationships>"#
        ),
    );
    put(
        "ppt/presentation.xml",
        format!(
            r#"<p:presentation xmlns:p="{P}" xmlns:r="{R}">
      <p:sldIdLst><p:sldId id="257" r:id="three"/><p:sldId id="259" r:id="one"/><p:sldId id="268" r:id="two"/></p:sldIdLst>
    </p:presentation>"#
        ),
    );
    put(
        "ppt/_rels/presentation.xml.rels",
        format!(
            r#"<Relationships xmlns="{PACKAGE}">
      <Relationship Id="one" Type="{R}/slide" Target="slides/slide1.xml"/>
      <Relationship Id="two" Type="{R}/slide" Target="/ppt/slides/slide2.xml"/>
      <Relationship Id="three" Type="{R}/slide" Target="slides/slide3.xml"/>
    </Relationships>"#
        ),
    );
    for (id, show, body) in [
        (
            1,
            "0",
            r#"<p:sp><p:txBody><a:p><a:r><a:t>Hidden slide</a:t></a:r></a:p></p:txBody></p:sp>"#,
        ),
        (
            2,
            "true",
            r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="28"/></p:nvGraphicFramePr>
          <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table">
          <a:tbl><a:tr><a:tc/></a:tr><a:tr>
          <a:tc hMerge="true"><a:txBody><a:p><a:r><a:t>Covered</a:t></a:r></a:p></a:txBody></a:tc>
          <a:tc><a:txBody><a:p/><a:p><a:r><a:t>Ready</a:t></a:r><a:br/><a:r><a:t>42</a:t></a:r></a:p></a:txBody></a:tc>
          </a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#,
        ),
        (
            3,
            "1",
            r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="3" hidden="1"/></p:nvGrpSpPr>
          <p:sp><p:txBody><a:p><a:r><a:t>Hidden group</a:t></a:r></a:p></p:txBody></p:sp></p:grpSp>
          <p:grpSp><p:nvGrpSpPr><p:cNvPr id="15"/></p:nvGrpSpPr>
          <p:sp><p:nvSpPr><p:cNvPr id="33"/></p:nvSpPr><p:txBody>
          <a:p><a:r><a:t>Before</a:t></a:r><a:fld><a:t>Cached</a:t></a:fld><a:r><a:t>After</a:t></a:r></a:p>
          <a:p/><a:p><a:r><a:t>Rea</a:t></a:r><a:r><a:t>dy</a:t></a:r><a:br/><a:r><a:t>42</a:t></a:r></a:p>
          </p:txBody></p:sp></p:grpSp>"#,
        ),
    ] {
        put(
            &format!("ppt/slides/slide{id}.xml"),
            format!(
                r#"<p:sld xmlns:p="{P}" xmlns:a="{A}" show="{show}">
          <p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1"/></p:nvGrpSpPr>{body}</p:spTree></p:cSld></p:sld>"#
            ),
        );
    }
    put("ppt/slides/slide9.xml", "not a member of the deck".into());
    assert!(found || change.0.is_empty());
    zip.finish().unwrap().into_inner()
}

#[test]
fn display_order_hidden_groups_and_physical_table_positions() {
    let deck = project("pptx", &fixture(("", ""))).unwrap();
    assert_eq!(deck.warnings, [Warning::UnsupportedPart]);
    assert_eq!(deck.records.len(), 2);
    for (record, locator) in deck.records.iter().zip([
        "Slide 1 / part 3 / shape 33 / paragraph 3",
        "Slide 3 / part 2 / shape 28 / row 2 / cell 2 / paragraph 2",
    ]) {
        assert_eq!(record.text, "Ready\n42");
        assert_eq!(record.locator, locator);
    }
}

#[test]
fn unresolved_or_ambiguous_deck_identity_is_never_guessed() {
    for change in [
        ("ppt/presentation.xml", "ppt/other.xml"),
        ("Id=\"two\"", "Id=\"two\" TargetMode=\"External\""),
        ("Id=\"two\"", "Id=\"one\""),
        ("id=\"259\"", "id=\"257\""),
        ("r:id=\"one\"", "r:id=\"missing\""),
        ("r:id=\"two\"", "r:id=\"three\""),
        ("slides/slide1.xml", "slides/slide8.xml"),
        ("slides/slide1.xml", "slides/../slides/slide1.xml"),
        ("id=\"33\"", "id=\"15\""),
        ("hidden=\"1\"", "hidden=\"invalid\""),
        ("show=\"true\"", "show=\"sometimes\""),
    ] {
        assert!(project("pptx", &fixture(change)).is_err(), "{change:?}");
    }
}
