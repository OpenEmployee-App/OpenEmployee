use super::*;
use serde_json::json;

mod media_positions;
mod table_context;

#[test]
fn long_rows_pin_only_the_intersecting_cell_bytes() {
    let text = format!("A: Café\tB: {}\tC: 730", "730 ".repeat(850));
    let row = Fragment::new(Method::Table, "Row 2 / A:C".into(), text.clone());
    let mut extraction = Extraction {
        records: vec![row],
        warnings: vec![],
    };
    let windows = extraction.locations("tsv").unwrap();
    assert_eq!(windows.len(), 3);
    let (b, c) = (text.find("730").unwrap(), text.rfind("730").unwrap());
    let first = &windows[0]["extracted"];
    assert_eq!(first["cells"]["A2"], json!([3, 8]));
    assert_eq!(first["cells"]["B2"], json!([b, b + 445 * 4 - 1]));
    assert!(first["cells"].get("C2").is_none());
    let last = &windows[2]["extracted"];
    assert_eq!(last["end_byte"], text.len());
    assert_eq!(last["cells"]["C2"], json!([c, c + 3]));
    assert_eq!(last["cells"]["B2"][0], last["start_byte"]);
    assert!(last["cells"].get("A2").is_none());
    extraction.records[0].text = "A: note\tinside\tB: 8\tC: 9".into();
    assert!(
        extraction.locations("csv").unwrap()[0]["extracted"]
            .get("cells")
            .is_none()
    );
    extraction.records[0].text = "A: note\tB: 8\tC: 9".into();
    extraction.warnings.push(Warning::TextLimit);
    assert!(
        extraction.locations("csv").unwrap()[0]["extracted"]
            .get("cells")
            .is_none()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn equal_timestamps_resolve_the_exact_reviewed_segment(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Test", "Editor").await.unwrap();
    let editor = store.authenticate(&token).await.unwrap();
    let collection = store
        .create_collection(&editor, Uuid::new_v4(), "Audio")
        .await
        .unwrap();
    let info = FileMetadata {
        name: "routing.wav".into(),
        format: "wav".into(),
        allow_transcription: true,
        ..metadata()
    };
    let FileStart::Extract(ticket) = store
        .begin_file_review(&editor, collection, Uuid::new_v4(), info)
        .await
        .unwrap()
    else {
        panic!("new review")
    };
    let mut cue = Fragment::new(
        Method::Transcription,
        "Recording / 20125-30243 ms".into(),
        "  Café route".into(),
    );
    cue.time_ms = Some([20125, 30243]);
    let staged = Extraction {
        records: vec![cue.clone(), cue],
        warnings: vec![Warning::MachineTranscript],
    };
    let review = store
        .save_file_review(&editor, *ticket, staged)
        .await
        .unwrap();
    assert!(
        store
            .publish_file_review(&editor, review.id, &review.digest, false)
            .await
            .is_err()
    );
    let published = store
        .publish_file_review(&editor, review.id, &review.digest, true)
        .await
        .unwrap();
    let hits = store
        .search_knowledge(
            &editor,
            KnowledgeQuery {
                collection_id: Some(collection),
                query: "route".into(),
                limit: Some(5),
            },
        )
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert_ne!(hits[0].citation_id, hits[1].citation_id);
    for (index, hit) in hits.iter().enumerate() {
        let old = store
            .file_provenance(&editor, hit.citation_id)
            .await
            .unwrap();
        assert!(old["locations"][0].get("extracted").is_none());
        let checked = store
            .citation_with_position(&editor, hit.citation_id, true)
            .await
            .unwrap();
        let file = checked.file.unwrap();
        assert_eq!(file["locations"].as_array().unwrap().len(), 1);
        let location = &file["locations"][0];
        assert_eq!(location["time_ms"], json!([20125, 30243]));
        assert_eq!(
            location["extracted"],
            json!({"record":index+1,"start_byte":2,"end_byte":13})
        );
    }
    store
        .remove_knowledge(&editor, collection, published.object_id, published.revision)
        .await
        .unwrap();
    for hit in hits {
        assert!(matches!(
            store
                .citation_with_position(&editor, hit.citation_id, true)
                .await,
            Err(Error::NotFound)
        ));
    }
}

fn native(page: &str, text: &str) -> Fragment {
    Fragment::new(Method::PdfText, page.into(), text.into())
}

#[test]
fn repeated_deck_excerpts_require_the_original_slide_and_shape() {
    let label = "Slide 3 / part 7 / shape 17 / row 2 / cell 6 / paragraph 4";
    let make = |name: &str| Fragment::new(Method::Office, name.into(), "Café ".repeat(848));
    let deck = Extraction {
        records: vec![make(label)],
        warnings: vec![],
    };
    let fields = deck.locations("pptx").unwrap();
    assert_eq!(fields.len(), 2);
    for (i, row) in fields.iter().enumerate() {
        assert_eq!(row["passage_ordinal"], i);
        assert_eq!(
            row["pptx"],
            json!({"slide":3,"part":7,"shape_id":17,"row":2,"cell":6,"paragraph":4,
            "start_byte":2400*i,"end_byte":2400*i+2687})
        );
    }
    for bad in [
        label,
        "Slide 7 / paragraph 4",
        "Slide 3 / part 8 / shape 9 / paragraph 1",
        "Slide 4 / part 7 / shape 11 / paragraph 1",
        "Slide 2 / part 8 / shape 9 / paragraph 1",
        "Slide 3 / part 7 / shape 19 / row 2 / paragraph 4",
        "Slide 3 / part 7 / shape 0 / paragraph 1",
    ] {
        assert!(
            Extraction {
                records: vec![make(label), make(bad)],
                warnings: vec![]
            }
            .locations("pptx")
            .is_err(),
            "{bad}"
        );
    }
}

#[test]
fn json_coordinates_must_be_complete_ordered_and_bound_to_the_file() {
    let mut file = metadata();
    file.format = "jsonl".into();
    file.bytes = 28;
    let first = Fragment::new(Method::Table, "Line 1 / $/tax".into(), "125.00".into());
    let mut staged = Extraction {
        records: vec![first.clone()],
        warnings: vec![],
    };
    assert!(staged.validate_fields(&file, false).is_err());
    staged.validate_fields(&file, true).unwrap();
    assert!(staged.locations("jsonl").unwrap()[0].get("json").is_none());
    staged.records[0].json = Some(JsonOrigin {
        line: 1,
        ranges: vec![[7, 13]],
    });
    staged.validate_fields(&file, false).unwrap();
    assert!(staged.validate_fields(&metadata(), false).is_err());
    staged.records.push(first);
    for bad in [
        None,
        Some((2, vec![])),
        Some((1, vec![[21, 27]])),
        Some((2, vec![[20, 26], [21, 27]])),
        Some((2, vec![[23, 29]])),
        Some((2, vec![[8, 14]])),
        Some((2, vec![[21, 24]])),
    ] {
        staged.records[1].locator = "Line 2 / $/tax".into();
        staged.records[1].json = bad.map(|(line, ranges)| JsonOrigin { line, ranges });
        assert!(staged.validate_fields(&file, true).is_err());
    }
    staged.records[1].json = Some(JsonOrigin {
        line: 2,
        ranges: vec![[21, 27]],
    });
    staged.validate_fields(&file, false).unwrap();
    for path in [
        "Line 2 / $/a~b",
        "Line 2 / $/bad~",
        "Line 02 / $/tax",
        "Line 2 / $tax",
    ] {
        staged.records[1].locator = path.into();
        assert!(staged.validate_fields(&file, false).is_err());
    }
}

#[test]
fn pdf_locations_distinguish_overlaps_on_skipped_and_scanned_pages() {
    let line = ["Café"; 8].join(" ");
    let repeated = vec![line.as_str(); 106].join("\n");
    let mut scanned = extraction().records.remove(0);
    scanned.locator = "Page 4 / block 2 / paragraph 1 / line 3".into();
    let file = Extraction {
        records: vec![
            native("Page 1", "Cover"),
            native("Page 3", &repeated),
            scanned,
        ],
        warnings: vec![Warning::MissingPage, Warning::LowConfidence],
    };
    let positions = file.locations("pdf").unwrap();
    assert_eq!(positions.len(), 4);
    let width = line.len() + 1;
    let end = 56 * width - 1;
    assert_eq!(&repeated[..end], &repeated[50 * width..]);
    assert_eq!(
        positions[1]["pdf"],
        json!({"page":3, "start_line":1, "end_line":56,
        "start_byte":0, "end_byte":end})
    );
    assert_eq!(
        positions[2]["pdf"],
        json!({"page":3, "start_line":51, "end_line":106,
        "start_byte":50*width, "end_byte":repeated.len()})
    );
    assert_eq!(positions[3]["passage_ordinal"], 3);
    assert_eq!(
        positions[3]["pdf"],
        json!({"page":4,"block":2,"paragraph":1,"line":3,
        "start_byte":0,"end_byte":file.records[2].text.len()})
    );
    assert_eq!(positions[3]["region"], json!([10, 30, 90, 14]));
    assert_eq!(positions[3]["confidence_percent"], 65);
}

#[test]
fn pdf_locations_do_not_infer_pages_from_ambiguous_labels() {
    for label in [
        "Page 0",
        "Page 17",
        "Page 01",
        "Page 2 / line 3",
        "Page 1 / block 2 / paragraph 1 / line 3",
    ] {
        let file = Extraction {
            records: vec![native(label, "quoted terms")],
            warnings: vec![],
        };
        assert!(file.locations("pdf").is_err(), "{label}");
    }
    let mut scanned = extraction().records.remove(0);
    scanned.locator = "Page 1 / block 2 / paragraph 1 / line 3".into();
    for records in [
        vec![native("Page 2", "b"), native("Page 1", "a")],
        vec![native("Page 1", "a"), native("Page 1", "b")],
        vec![native("Page 1", "a"), scanned.clone()],
        vec![scanned.clone(), scanned],
    ] {
        assert!(
            Extraction {
                records,
                warnings: vec![]
            }
            .locations("pdf")
            .is_err()
        );
    }
}

#[test]
fn word_locations_reject_ambiguous_or_unsupported_coordinates() {
    let record = |locator: &str| Fragment::new(Method::Office, locator.into(), "Amount 42".into());
    for locator in [
        "Paragraph 0",
        "Body / paragraph 2 / row 3",
        "Body / paragraph 01",
        "Table 1 / cell 1 / paragraph 2",
        "Table 1 / row 2 / cell 0 / paragraph 1",
        "Table 1 / row 50001 / cell 3 / paragraph 2",
    ] {
        assert!(word_location(&record(locator)).is_err());
    }
    let paragraph = record("Table 1 / row 2 / cell 1 / paragraph 3");
    let duplicate = Extraction {
        records: vec![paragraph.clone(), paragraph],
        warnings: vec![],
    };
    assert!(duplicate.locations("docx").is_err());
}

fn metadata() -> FileMetadata {
    FileMetadata {
        name: "scan.png".into(),
        format: "png".into(),
        sha256: sha256(b"fixture file"),
        bytes: 12,
        external_id: "STAFF-7".into(),
        title: "Approved holidays".into(),
        expected_revision: 0,
        authority: KnowledgeUse::Procedure,
        allow_transcription: false,
    }
}

fn extraction() -> Extraction {
    let mut record = Fragment::new(
        Method::Ocr,
        "Page 1 / line 2".into(),
        "Annual leave is confirmed in writing.".into(),
    );
    record.region = Some([10, 30, 90, 14]);
    record.confidence_percent = Some(65);
    Extraction {
        records: vec![record],
        warnings: vec![Warning::LowConfidence],
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn private_file_review_requires_exact_current_approval_and_preserves_citation_provenance(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Test", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let editor = store.add_employee(&admin, "Editor").await.unwrap();
    let user = store
        .authenticate(&store.employee_session(&admin, editor.id).await.unwrap())
        .await
        .unwrap();
    let collection = store
        .create_collection(&user, Uuid::new_v4(), "Procedures")
        .await
        .unwrap();
    let key = Uuid::new_v4();
    assert!(
        store
            .begin_file_review(&admin, collection, key, metadata())
            .await
            .is_err()
    );
    let FileStart::Extract(ticket) = store
        .begin_file_review(&user, collection, key, metadata())
        .await
        .unwrap()
    else {
        panic!()
    };
    let saved = store
        .save_file_review(&user, *ticket, extraction())
        .await
        .unwrap();
    let FileStart::Existing(existing) = store
        .begin_file_review(&user, collection, key, metadata())
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(existing.id, saved.id);
    let query = || KnowledgeQuery {
        query: "leave".into(),
        collection_id: None,
        limit: None,
    };
    assert!(
        store
            .search_knowledge(&user, query())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(store.file_review(&admin, saved.id).await.is_err());
    assert!(
        store
            .publish_file_review(&user, saved.id, &saved.digest, false)
            .await
            .is_err()
    );
    assert!(
        store
            .publish_file_review(&user, saved.id, "wrong", true)
            .await
            .is_err()
    );
    let receipt = store
        .publish_file_review(&user, saved.id, &saved.digest, true)
        .await
        .unwrap();
    assert_eq!(
        receipt,
        store
            .publish_file_review(&user, saved.id, &saved.digest, true)
            .await
            .unwrap()
    );
    let current = store.file_review(&user, saved.id).await.unwrap();
    assert!(current.extraction.is_none());
    let hits = store.search_knowledge(&user, query()).await.unwrap();
    assert_eq!(hits.len(), 1);
    let id = hits[0].citation_id;
    assert!(store.file_provenance(&admin, id).await.is_err());
    let provenance = store.file_provenance(&user, id).await.unwrap();
    assert_eq!(provenance["locations"][0]["confidence_percent"], 65);
    assert_eq!(
        provenance["locations"][0]["region"],
        json!([10, 30, 90, 14])
    );
    store
        .remove_knowledge(&user, collection, receipt.object_id, receipt.revision)
        .await
        .unwrap();
    assert!(store.file_provenance(&user, id).await.is_err());
    assert!(
        store
            .publish_file_review(&user, saved.id, &saved.digest, true)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn file_review_fences_reissued_grants_and_expires_unpublished_content(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Test", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let person = store.add_employee(&admin, "Guest").await.unwrap().id;
    let user = store
        .authenticate(&store.employee_session(&admin, person).await.unwrap())
        .await
        .unwrap();
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Private")
        .await
        .unwrap();
    let grant = || {
        Some(CollectionGrant {
            principal_id: person,
            can_publish: true,
            can_delegate: false,
            expires_at: None,
        })
    };
    store
        .set_collection_grant(&admin, collection, 1, person, grant())
        .await
        .unwrap();
    let FileStart::Extract(ticket) = store
        .begin_file_review(&user, collection, Uuid::new_v4(), metadata())
        .await
        .unwrap()
    else {
        panic!()
    };
    let FileStart::Extract(other) = store
        .begin_file_review(&user, collection, Uuid::new_v4(), metadata())
        .await
        .unwrap()
    else {
        panic!()
    };
    let saved = store
        .save_file_review(&user, *ticket, extraction())
        .await
        .unwrap();
    store
        .set_collection_grant(&admin, collection, 2, person, None)
        .await
        .unwrap();
    store
        .set_collection_grant(&admin, collection, 3, person, grant())
        .await
        .unwrap();
    assert!(
        store
            .save_file_review(&user, *other, extraction())
            .await
            .is_err()
    );
    assert!(
        store
            .publish_file_review(&user, saved.id, &saved.digest, true)
            .await
            .is_err()
    );
    sqlx::query("UPDATE knowledge_file_reviews SET expires_at=clock_timestamp()")
        .execute(store.postgres())
        .await
        .unwrap();
    assert_eq!(store.expire_file_reviews().await.unwrap(), 1);
}
