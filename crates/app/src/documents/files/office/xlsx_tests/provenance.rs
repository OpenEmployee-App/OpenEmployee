use super::*;
use openemployee_store::{
    Human, KnowledgeQuery, KnowledgeUse, Store,
    file::{FileMetadata, FileStart},
};
use serde_json::{Value, json};
use uuid::Uuid;

fn cells(value: &str) -> String {
    format!(
        r#"<sheetData>
        <row r="6"><c r="AA6" t="inlineStr"><is><t>Shipping weight</t></is></c></row>
        <row r="7"><c r="AA7" t="inlineStr"><is><t xml:space="preserve">{value}</t></is></c></row>
    </sheetData>"#
    )
}

async fn publish(
    store: &Store,
    owner: &Human,
    collection: Uuid,
    revision: i64,
    bytes: Vec<u8>,
) -> (String, Vec<Value>) {
    let digest = openemployee_domain::sha256(&bytes);
    let metadata = FileMetadata {
        name: "shipment.xlsx".into(),
        format: "xlsx".into(),
        sha256: digest.clone(),
        bytes: bytes.len(),
        external_id: "shipment/current".into(),
        title: "Dispatch slips".into(),
        expected_revision: revision,
        authority: KnowledgeUse::Record,
        allow_transcription: false,
    };
    let FileStart::Extract(ticket) = store
        .begin_file_review(owner, collection, Uuid::new_v4(), metadata)
        .await
        .unwrap()
    else {
        panic!("fresh upload")
    };
    let mut wire = b"OEF1\x04xlsx".to_vec();
    wire.extend_from_slice(&bytes);
    let extraction =
        serde_json::from_slice(&crate::documents::files::read_frame(&wire).unwrap()).unwrap();
    let review = store
        .save_file_review(owner, *ticket, extraction)
        .await
        .unwrap();
    let publication = store
        .publish_file_review(owner, review.id, &review.digest, false)
        .await
        .unwrap();
    assert_eq!(publication.revision, revision + 1);
    let first = store
        .search_knowledge(
            owner,
            KnowledgeQuery {
                query: "Shipping weight".into(),
                collection_id: Some(collection),
                limit: Some(1),
            },
        )
        .await
        .unwrap()
        .remove(0);
    let grid = store
        .calculation_rows(owner, first.citation_id, None, false)
        .await
        .unwrap();
    assert!(grid["next"].is_null());
    (digest, grid["rows"].as_array().unwrap().clone())
}

fn citation(row: &Value) -> Uuid {
    serde_json::from_value(row["passage"]["citation_id"].clone()).unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn repeated_excerpts_resolve_to_their_own_sheet_and_byte_span_on_one_revision(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Harbor", "Publisher").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let member = store.add_employee(&owner, "Reader").await.unwrap().id;
    let reader = store
        .authenticate(&store.employee_session(&owner, member).await.unwrap())
        .await
        .unwrap();
    let collection = store
        .create_collection(&owner, Uuid::new_v4(), "Shipping")
        .await
        .unwrap();
    let unit = "Caf\u{e9} 42 ";
    // Two identical 448-word search excerpts overlap by 48 words.
    let long = format!("  {}", unit.repeat(424));
    let first = book(&[("North", &cells(&long)), ("South", &cells(unit))]);
    let (digest, rows) = publish(&store, &owner, collection, 0, first).await;
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[1]["passage"]["excerpt"], rows[2]["passage"]["excerpt"]);
    assert_ne!(citation(&rows[1]), citation(&rows[2]));
    for (index, sheet, start) in [
        (1, "North", 2),
        (2, "North", 2 + unit.len() * 200),
        (4, "South", 0),
    ] {
        let row = &rows[index];
        let source = if sheet == "North" {
            long.as_str()
        } else {
            unit
        };
        let excerpt = row["passage"]["excerpt"].as_str().unwrap();
        let end = start + excerpt.len();
        let proof = store.file_provenance(&owner, citation(row)).await.unwrap();
        assert_eq!(proof["sha256"], digest);
        assert_eq!(proof["locations"].as_array().unwrap().len(), 1);
        assert_eq!(
            proof["locations"][0]["cell"],
            json!({
                "sheet":sheet,"address":"AA7","column":27,"row":7,"start_byte":start,"end_byte":end
            })
        );
        assert_eq!(&source[start..end], excerpt);
        let position = start + row["numbers"][0]["offset"].as_u64().unwrap() as usize;
        assert_eq!(&source[position..position + 2], "42");
        assert!(store.file_provenance(&reader, citation(row)).await.is_err());
    }
    let edited = book(&[("North", &cells(&long)), ("South", &cells("Updated 43"))]);
    let (changed, new) = publish(&store, &owner, collection, 1, edited).await;
    assert_ne!(changed, digest);
    for old in &rows {
        assert!(store.file_provenance(&owner, citation(old)).await.is_err());
        assert!(
            store
                .calculation_rows(&owner, citation(old), None, true)
                .await
                .is_err()
        );
    }
    assert_eq!(new[4]["passage"]["excerpt"], "Updated 43");
    let proof = store
        .file_provenance(&owner, citation(&new[4]))
        .await
        .unwrap();
    assert_eq!(proof["sha256"], changed);
    assert_eq!(proof["locations"][0]["cell"]["sheet"], "South");
}
