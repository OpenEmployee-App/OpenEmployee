use super::*;
use openemployee_store::{
    CollectionGrant, Human, KnowledgeQuery, KnowledgeUse, Store,
    file::{FileMetadata, FileStart},
};
use serde_json::{Value, json};
use uuid::Uuid;

fn invoice(value: &str) -> Vec<u8> {
    let repeat = format!("{value} ").repeat(424);
    word(&format!(
        r#"
       <w:p><w:r><w:t xml:space="preserve">  {repeat}</w:t></w:r></w:p>
       <w:tbl><w:tblGrid><w:gridCol/><w:gridCol/></w:tblGrid>
          <w:tr><w:tc><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr>
          <w:tr><w:tc><w:p><w:r><w:t>{value}</w:t></w:r></w:p></w:tc>
             <w:tc><w:p/><w:p><w:r><w:t>{value}</w:t></w:r></w:p></w:tc></w:tr>
       </w:tbl>
       <w:p><w:r><w:t>{value}</w:t></w:r></w:p>"#
    ))
}

async fn publish(
    store: &Store,
    owner: &Human,
    collection: Uuid,
    revision: i64,
    bytes: &[u8],
    legacy: bool,
) -> String {
    let digest = openemployee_domain::sha256(bytes);
    let FileStart::Extract(ticket) = store
        .begin_file_review(
            owner,
            collection,
            Uuid::new_v4(),
            FileMetadata {
                name: "invoice.docx".into(),
                format: "docx".into(),
                title: "Harbor invoice".into(),
                authority: KnowledgeUse::Record,
                external_id: "invoice/dispatch".into(),
                expected_revision: revision,
                allow_transcription: false,
                bytes: bytes.len(),
                sha256: digest.clone(),
            },
        )
        .await
        .unwrap()
    else {
        panic!("new file review")
    };
    let mut records = extract(bytes).unwrap();
    if legacy {
        assert_eq!(records.records.len(), 1);
        records.records[0].locator = "Paragraph 1".into();
    }
    let review = store
        .save_file_review(owner, *ticket, records)
        .await
        .unwrap();
    let receipt = store
        .publish_file_review(owner, review.id, &review.digest, false)
        .await
        .unwrap();
    assert_eq!(receipt.revision, revision + 1);
    digest
}

async fn passages(store: &Store, reader: &Human, collection: Uuid) -> Vec<Value> {
    let first = store
        .search_knowledge(
            reader,
            KnowledgeQuery {
                query: "Harbor invoice".into(),
                collection_id: Some(collection),
                limit: Some(1),
            },
        )
        .await
        .unwrap()
        .remove(0);
    let grid = store
        .calculation_rows(reader, first.citation_id, None, false)
        .await
        .unwrap();
    assert!(grid["next"].is_null());
    grid["rows"].as_array().unwrap().clone()
}

fn citation(row: &Value) -> Uuid {
    serde_json::from_value(row["passage"]["citation_id"].clone()).unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn exact_docx_cells_and_spans_require_current_access_and_revision(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Harbor", "Publisher").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let member = store.add_employee(&owner, "Reader").await.unwrap().id;
    let reader = store
        .authenticate(&store.employee_session(&owner, member).await.unwrap())
        .await
        .unwrap();
    let collection = store
        .create_collection(&owner, Uuid::new_v4(), "Invoices")
        .await
        .unwrap();
    let generation = store
        .set_collection_grant(
            &owner,
            collection,
            1,
            member,
            Some(CollectionGrant {
                principal_id: member,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();

    let old = word("<w:p><w:r><w:t>Previous total</w:t></w:r></w:p>");
    publish(&store, &owner, collection, 0, &old, true).await;
    let legacy = citation(&passages(&store, &reader, collection).await[0]);
    let proof = store.file_provenance(&reader, legacy).await.unwrap();
    assert_eq!(proof["locations"][0]["locator"], "Paragraph 1");
    assert!(proof["locations"][0].get("docx").is_none());

    let repeated = "Caf\u{e9} 42";
    let unit = format!("{repeated} ");
    let long = format!("  {}", unit.repeat(424));
    let digest = publish(&store, &owner, collection, 1, &invoice(repeated), false).await;
    assert!(store.checked_citation(&reader, legacy).await.is_err());
    let rows = passages(&store, &reader, collection).await;
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0]["passage"]["excerpt"], rows[1]["passage"]["excerpt"]);
    assert_ne!(citation(&rows[0]), citation(&rows[1]));
    for (row, (mut expected, locator, start)) in rows.iter().zip([
        (json!({"paragraph":1}), "Body / paragraph 1", 2),
        (
            json!({"paragraph":1}),
            "Body / paragraph 1",
            2 + unit.len() * 200,
        ),
        (
            json!({"table":1,"row":2,"cell":1,"paragraph":1}),
            "Table 1 / row 2 / cell 1 / paragraph 1",
            0,
        ),
        (
            json!({"table":1,"row":2,"cell":2,"paragraph":2}),
            "Table 1 / row 2 / cell 2 / paragraph 2",
            0,
        ),
        (json!({"paragraph":2}), "Body / paragraph 2", 0),
    ]) {
        let source = if start == 0 { repeated } else { long.as_str() };
        let checked = store
            .checked_citation(&reader, citation(row))
            .await
            .unwrap();
        let proof = checked.file.unwrap();
        assert_eq!(proof["sha256"], digest);
        assert_eq!(proof["locations"].as_array().unwrap().len(), 1);
        let location = &proof["locations"][0];
        assert_eq!(checked.hit.locator, locator);
        assert_eq!(location["locator"], locator);
        assert!(location.get("passage_ordinal").is_none());
        let end = start + checked.hit.excerpt.len();
        expected["start_byte"] = json!(start);
        expected["end_byte"] = json!(end);
        assert_eq!(location["docx"], expected);
        assert_eq!(&source[start..end], checked.hit.excerpt);
        let offset = start + row["numbers"][0]["offset"].as_u64().unwrap() as usize;
        assert_eq!(&source[offset..offset + 2], "42");
    }

    store
        .set_collection_grant(&owner, collection, generation, member, None)
        .await
        .unwrap();
    for row in &rows {
        assert!(
            store
                .checked_citation(&reader, citation(row))
                .await
                .is_err()
        );
    }
    let prior = passages(&store, &owner, collection).await;
    let replacement = publish(&store, &owner, collection, 2, &invoice("Changed 43"), false).await;
    assert_ne!(replacement, digest);
    for row in prior {
        assert!(store.file_provenance(&owner, citation(&row)).await.is_err());
    }
    let changed = passages(&store, &owner, collection).await;
    let checked = store
        .checked_citation(&owner, citation(&changed[3]))
        .await
        .unwrap();
    assert_eq!(checked.hit.excerpt, "Changed 43");
    let proof = checked.file.unwrap();
    assert_eq!(proof["sha256"], replacement);
    assert_eq!(
        proof["locations"][0]["docx"],
        json!({"table":1,"row":2,"cell":2,"paragraph":2,"start_byte":0,"end_byte":10})
    );
}
