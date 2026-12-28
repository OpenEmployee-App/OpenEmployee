use super::*;
use crate::documents::files::project;
use std::io::Write;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn spreadsheet(sheets: &str) -> Vec<u8> {
    let content = format!(
        r#"<office:document-content xmlns:office="{OFFICE}" xmlns:table="{TABLE}"
      xmlns:text="{TEXT}" xmlns:style="{STYLE}" office:version="1.3">
      <office:automatic-styles>
        <style:style style:family="table" style:name="hidden-child" style:parent-style-name="hidden"/>
      </office:automatic-styles>
      <office:body><office:spreadsheet>{sheets}</office:spreadsheet></office:body>
    </office:document-content>"#
    );
    let styles = format!(
        r#"<office:document-styles xmlns:office="{OFFICE}" xmlns:table="{TABLE}" xmlns:style="{STYLE}">
        <office:styles><style:style style:family="table" style:name="hidden">
        <style:table-properties table:display="false"/></style:style></office:styles>
        </office:document-styles>"#
    );
    let manifest = format!(
        r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">
        <manifest:file-entry manifest:media-type="{MIME}" manifest:full-path="/"/>
        <manifest:file-entry manifest:media-type="text/xml" manifest:full-path="content.xml"/>
        <manifest:file-entry manifest:media-type="text/xml" manifest:full-path="styles.xml"/>
        </manifest:manifest>"#
    );
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, value) in [
        ("mimetype", MIME),
        ("content.xml", &content),
        ("styles.xml", &styles),
        ("META-INF/manifest.xml", &manifest),
    ] {
        zip.start_file(
            name,
            SimpleFileOptions::default().compression_method(if name == "mimetype" {
                CompressionMethod::Stored
            } else {
                CompressionMethod::Deflated
            }),
        )
        .unwrap();
        zip.write_all(value.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn sheet(rows: &str) -> String {
    format!(r#"<table:table table:name="Receipts">{rows}</table:table>"#)
}

#[test]
fn sparse_rows_repeats_and_typed_values_preserve_real_cell_addresses() {
    let data = spreadsheet(&sheet(
        r#"
      <table:table-column table:number-columns-repeated="16384"/>
      <table:table-row table:number-rows-repeated="1000000"><table:table-cell table:number-columns-repeated="16384"/></table:table-row>
      <table:table-row-group><table:table-row table:number-rows-repeated="2">
        <table:table-cell table:number-columns-repeated="25"/>
        <table:table-cell office:value-type="string"><text:p>North<text:s text:c="2"/><text:span>Bay</text:span></text:p><text:p>Station</text:p></table:table-cell>
        <table:table-cell office:value-type="float" office:value="42.75" table:number-columns-repeated="2"/>
        <table:table-cell office:value-type="boolean" office:boolean-value="true"/>
        <table:table-cell office:value-type="date" office:date-value="2026-10-03"/>
        <table:table-cell office:value-type="time" office:time-value="PT3H"/>
        <table:table-cell office:value-type="currency" office:value="88.7" office:currency="USD"><text:p>$88.70</text:p></table:table-cell>
        <table:covered-table-cell/>
        <table:table-cell office:value-type="string" office:string-value="handoff"/>
        <table:table-cell office:value-type="currency" office:value="5" office:currency="GBP"/>
        <table:table-cell office:value-type="percentage" office:value="0.5"/>
      </table:table-row></table:table-row-group>"#,
    ));
    let result = project("ods", &data).unwrap();
    assert!(result.warnings.is_empty());
    assert_eq!(result.records.len(), 20);
    for (i, (col, text)) in [
        ("Z", "North  Bay\nStation"),
        ("AA", "42.75"),
        ("AB", "42.75"),
        ("AC", "TRUE"),
        ("AD", "2026-10-03"),
        ("AE", "PT3H"),
        ("AF", "$88.70"),
        ("AH", "handoff"),
        ("AI", "5 GBP"),
        ("AJ", "0.5 (percentage fraction)"),
    ]
    .iter()
    .enumerate()
    {
        for (offset, n) in [(0, 1000001), (10, 1000002)] {
            let cell = &result.records[i + offset];
            assert_eq!(cell.method, Method::Table);
            assert_eq!(cell.locator, format!("Receipts!{col}{n}"));
            assert_eq!(cell.text, *text);
        }
    }
}

fn partial() -> Vec<u8> {
    spreadsheet(
        r#"
      <table:table table:name="Protected" table:style-name="hidden-child">
        <table:table-row><table:table-cell><text:p>PRIVATE tab</text:p></table:table-cell></table:table-row>
      </table:table>
      <table:table table:name="Inventory">
        <table:table-header-columns><table:table-column/></table:table-header-columns>
        <table:table-column-group table:display="false"><table:table-column table:number-columns-repeated="2"/></table:table-column-group>
        <table:table-column table:visibility="collapse"/>
        <table:table-row table:visibility="filter" table:number-rows-repeated="3"><table:table-cell><text:p>PRIVATE row</text:p></table:table-cell></table:table-row>
        <table:table-row>
          <table:table-cell table:formula="of:=1+2" office:value-type="float" office:value="3"><text:p>PRIVATE cached</text:p></table:table-cell>
          <table:table-cell table:number-columns-repeated="3"><text:p>PRIVATE columns</text:p></table:table-cell>
          <table:table-cell><office:annotation><text:p>PRIVATE comment</text:p></office:annotation><text:p>WAGON771</text:p></table:table-cell>
          <table:covered-table-cell><text:p>PRIVATE covered</text:p></table:covered-table-cell>
        </table:table-row>
      </table:table>
      <table:table table:name="Array"><table:table-row>
        <table:table-cell table:formula="of:=1+1" table:number-matrix-columns-spanned="2"/>
        <table:table-cell><text:p>PRIVATE matrix result</text:p></table:table-cell>
      </table:table-row></table:table>
      <table:table table:name="External"><table:table-source table:table-name="Remote"/><table:table-row>
        <table:table-cell><text:p>PRIVATE linked cache</text:p></table:table-cell>
      </table:table-row></table:table>"#,
    )
}

#[test]
fn hidden_ranges_annotations_and_formula_caches_do_not_become_evidence() {
    let bytes = partial();
    for wrong in ["odt", "odp"] {
        assert!(project(wrong, &bytes).is_err());
    }
    let result = project("ods", &bytes).unwrap();
    assert_eq!(result.records.len(), 1);
    assert_eq!(result.records[0].locator, "Inventory!E4");
    assert_eq!(result.records[0].text, "WAGON771");
    assert!(result.warnings.contains(&Warning::SkippedFormula));
    assert!(result.warnings.contains(&Warning::UnsupportedPart));
}

#[test]
fn malformed_or_oversized_spreadsheets_do_not_yield_a_plausible_partial_grid() {
    let valid = r#"<table:table-row><table:table-cell office:value-type="float" office:value="3"/></table:table-row>"#;
    for wrong in [
        r#"<table:table-row table:number-rows-repeated="0"/>"#,
        r#"<table:table-row table:number-rows-repeated="1048576"/>"#,
        r#"<table:table-row><table:table-cell table:number-columns-repeated="16384"/><table:table-cell/></table:table-row>"#,
        r#"<table:table-row><table:table-cell table:number-columns-repeated="999999999999999999999999999"/></table:table-row>"#,
        r#"<table:table-row><table:table-cell office:value-type="float" office:value="NaN"/></table:table-row>"#,
        r#"<table:table-row><table:table-cell><text:p><text:s text:c="999999999"/></text:p></table:table-cell></table:table-row>"#,
        r#"<table:table-row><table:table-cell office:value-type="boolean" office:boolean-value="maybe"/></table:table-row>"#,
        r#"<table:table-row table:visibility="unknown"/>"#,
        "<table:table-row>",
    ] {
        assert!(
            project("ods", &spreadsheet(&sheet(&format!("{valid}{wrong}")))).is_err(),
            "{wrong}"
        );
    }
    let duplicate = sheet(valid).repeat(2);
    assert!(project("ods", &spreadsheet(&duplicate)).is_err());
    let bomb = sheet(&format!(
        "<table:table-row><table:table-cell><text:p>{}</text:p></table:table-cell></table:table-row>",
        "a".repeat(2 * 1024 * 1024)
    ));
    assert!(project("ods", &spreadsheet(&bomb)).is_err());
    assert!(project("ods", &vec![b'X'; MAX_BYTES + 1]).is_err());
}

#[test]
fn nonempty_repeated_blocks_are_capped_in_row_major_order() {
    let bytes = spreadsheet(&sheet(
        r#"<table:table-row table:number-rows-repeated="1048576">
        <table:table-cell table:number-columns-repeated="2" office:value-type="string" office:string-value="receipt"/>
    </table:table-row>"#,
    ));
    let result = project("ods", &bytes).unwrap();
    assert_eq!(result.records.len(), 2048);
    assert_eq!(result.records.last().unwrap().locator, "Receipts!B1024");
    assert_eq!(result.warnings, [Warning::RecordLimit]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn reviewed_ods_coordinates_survive_publication_and_remain_private(pool: sqlx::PgPool) {
    use openemployee_store::{
        KnowledgeQuery, KnowledgeUse, Store,
        file::{FileMetadata, FileStart},
    };
    use uuid::Uuid;
    let bytes = partial();
    let digest = openemployee_domain::sha256(&bytes);
    let mut frame = b"OEF1\x03ods".to_vec();
    frame.extend_from_slice(&bytes);
    let extraction =
        serde_json::from_slice(&crate::documents::files::read_frame(&frame).unwrap()).unwrap();
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Rail", "Editor").await.unwrap();
    let editor = store.authenticate(&token).await.unwrap();
    let id = store.add_employee(&editor, "Visitor").await.unwrap().id;
    let other = store
        .authenticate(&store.employee_session(&editor, id).await.unwrap())
        .await
        .unwrap();
    let collection = store
        .create_collection(&editor, Uuid::new_v4(), "Reports")
        .await
        .unwrap();
    let metadata = FileMetadata {
        name: "inventory.ods".into(),
        format: "ods".into(),
        sha256: digest.clone(),
        bytes: bytes.len(),
        external_id: "transit/loads".into(),
        title: "Weekly inventory".into(),
        expected_revision: 0,
        authority: KnowledgeUse::Record,
        allow_transcription: false,
    };
    let FileStart::Extract(ticket) = store
        .begin_file_review(&editor, collection, Uuid::new_v4(), metadata)
        .await
        .unwrap()
    else {
        panic!()
    };
    let saved = store
        .save_file_review(&editor, *ticket, extraction)
        .await
        .unwrap();
    let query = || KnowledgeQuery {
        query: "WAGON771".into(),
        collection_id: Some(collection),
        limit: None,
    };
    assert!(
        store
            .search_knowledge(&editor, query())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(store.file_review(&other, saved.id).await.is_err());
    assert!(
        store
            .publish_file_review(&editor, saved.id, &saved.digest, false)
            .await
            .is_err()
    );
    let publication = store
        .publish_file_review(&editor, saved.id, &saved.digest, true)
        .await
        .unwrap();
    let hits = store.search_knowledge(&editor, query()).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].locator, "Inventory!E4");
    assert_eq!(hits[0].source_revision, format!("file:sha256:{digest}"));
    let citation = hits[0].citation_id;
    let proof = store.file_provenance(&editor, citation).await.unwrap();
    assert_eq!(proof["format"], "ods");
    assert_eq!(proof["sha256"], digest);
    assert_eq!(proof["locations"][0]["method"], "table");
    assert_eq!(proof["locations"][0]["locator"], "Inventory!E4");
    assert!(
        proof["warnings"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("skipped_formula"))
    );
    assert!(store.file_provenance(&other, citation).await.is_err());
    store
        .remove_knowledge(
            &editor,
            collection,
            publication.object_id,
            publication.revision,
        )
        .await
        .unwrap();
    assert!(store.file_provenance(&editor, citation).await.is_err());
}
