use super::*;

fn cue(start: u32, end: u32) -> Fragment {
    let mut record = Fragment::new(
        Method::Transcription,
        format!("Recording / {start}-{end} ms"),
        "Bay departure".into(),
    );
    record.time_ms = Some([start, end]);
    record
}

fn audio() -> Extraction {
    Extraction {
        records: vec![cue(210, 420), cue(320, 450)],
        warnings: vec![Warning::MachineTranscript],
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn inconsistent_media_cannot_become_a_review(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Media", "Editor").await.unwrap();
    let editor = store.authenticate(&token).await.unwrap();
    let collection = store
        .create_collection(&editor, Uuid::new_v4(), "Readings")
        .await
        .unwrap();
    let mut bad = Vec::new();
    let mut scan = extraction();
    scan.records[0].region = None;
    bad.push(("missing box", "png", scan));
    let mut scan = extraction();
    scan.records[0].region = Some([u32::MAX, 10, 2, 3]);
    bad.push(("overflowing box", "tiff", scan));
    let mut scan = extraction();
    scan.records[0].confidence_percent = None;
    bad.push(("missing confidence", "jpg", scan));
    let mut transcript = audio();
    transcript.records[1].time_ms = Some([320, 810]);
    bad.push(("different timestamp", "wav", transcript));
    let mut transcript = audio();
    transcript.records.reverse();
    bad.push(("out of order", "mp3", transcript));
    let mut transcript = audio();
    transcript.warnings.clear();
    bad.push(("missing machine warning", "ogg", transcript));
    bad.push(("audio labeled as image", "jpeg", audio()));
    bad.push(("image labeled as audio", "flac", extraction()));
    let mut accepted = Vec::new();
    for (label, format, body) in bad {
        let info = FileMetadata {
            name: format!("sample.{format}"),
            format: format.into(),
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
        match store.save_file_review(&editor, *ticket, body).await {
            Err(Error::Invalid(_)) => (),
            Ok(_) => accepted.push(label),
            Err(other) => panic!("{label}: {other:?}"),
        }
    }
    assert!(accepted.is_empty(), "accepted invalid media: {accepted:?}");
}

async fn stage(
    store: &Store,
    editor: &Human,
    collection: Uuid,
    info: FileMetadata,
    body: Extraction,
) -> FileReview {
    let FileStart::Extract(ticket) = store
        .begin_file_review(editor, collection, Uuid::new_v4(), info)
        .await
        .unwrap()
    else {
        panic!("new review")
    };
    store.save_file_review(editor, *ticket, body).await.unwrap()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn identical_upload_cannot_claim_conflicting_ocr_coordinates(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Media", "Editor").await.unwrap();
    let editor = store.authenticate(&token).await.unwrap();
    let collection = store
        .create_collection(&editor, Uuid::new_v4(), "Scanned receipts")
        .await
        .unwrap();
    let publish = async |review: &FileReview| {
        store
            .publish_file_review(&editor, review.id, &review.digest, true)
            .await
    };
    let first = stage(&store, &editor, collection, metadata(), extraction()).await;
    let original = publish(&first).await.unwrap();
    let current = FileMetadata {
        expected_revision: 1,
        ..metadata()
    };
    let retry = stage(&store, &editor, collection, current.clone(), extraction()).await;
    assert_eq!(publish(&retry).await.unwrap(), original);
    let mut changed = extraction();
    changed.records[0].region = Some([95, 33, 130, 20]);
    let moved = stage(&store, &editor, collection, current, changed).await;
    assert!(matches!(publish(&moved).await, Err(Error::Conflict(_))));
    let review = store.file_review(&editor, moved.id).await.unwrap();
    assert!(review.publication.is_none() && review.extraction.is_some());
    let hits = store
        .search_knowledge(
            &editor,
            KnowledgeQuery {
                collection_id: Some(collection),
                query: "leave".into(),
                limit: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    let proof = store
        .file_provenance(&editor, hits[0].citation_id)
        .await
        .unwrap();
    assert_eq!(proof["locations"][0]["region"], json!([10, 30, 90, 14]));
}

// These are reviewed reader outputs. No OCR or speech engine runs here.
fn media(format: &str, epoch: u32) -> (FileMetadata, Extraction) {
    let recorded = matches!(format, "wav" | "flac" | "ogg" | "mp3");
    let input = format!("{format} original {epoch}");
    let info = FileMetadata {
        name: format!("warehouse.{format}"),
        format: format.into(),
        sha256: sha256(input.as_bytes()),
        bytes: input.len(),
        allow_transcription: recorded,
        expected_revision: i64::from(epoch),
        ..metadata()
    };
    let start = 100 + epoch * 500;
    let extraction = if recorded {
        let part = cue(start, start + 450);
        Extraction {
            records: vec![part.clone(), part],
            warnings: vec![Warning::MachineTranscript],
        }
    } else {
        let mut scan = extraction();
        let line = &mut scan.records[0];
        line.text = "Bay departure".into();
        line.locator = "Page 1 / block 2 / paragraph 1 / line 1".into();
        line.region = Some([start, 30, 90, 14]);
        let mut other = line.clone();
        other.locator = "Page 1 / block 2 / paragraph 1 / line 2".into();
        other.region = Some([start, 50, 90, 14]);
        scan.records.push(other);
        scan
    };
    (info, extraction)
}

async fn withheld(store: &Store, person: &Human, ids: &[Uuid]) {
    for &id in ids {
        assert!(matches!(
            store.citation_with_position(person, id, true).await,
            Err(Error::NotFound)
        ));
        assert!(matches!(
            store.file_provenance(person, id).await,
            Err(Error::NotFound)
        ));
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn repeated_media_quotes_follow_the_current_revision_and_reader(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Media", "Editor").await.unwrap();
    let editor = store.authenticate(&token).await.unwrap();
    let person = store.add_employee(&editor, "Reader").await.unwrap().id;
    let reader_token = store.employee_session(&editor, person).await.unwrap();
    let reader = store.authenticate(&reader_token).await.unwrap();
    let mut unique = std::collections::BTreeSet::new();
    for format in [
        "png", "jpg", "jpeg", "tif", "tiff", "wav", "flac", "ogg", "mp3",
    ] {
        let collection = store
            .create_collection(&editor, Uuid::new_v4(), format)
            .await
            .unwrap();
        let grant = || {
            Some(CollectionGrant {
                principal_id: person,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            })
        };
        let generation = store
            .set_collection_grant(&editor, collection, 1, person, grant())
            .await
            .unwrap();
        let mut old = Vec::new();
        for epoch in [0, 1] {
            let (info, projection) = media(format, epoch);
            let review = stage(
                &store,
                &editor,
                collection,
                info.clone(),
                projection.clone(),
            )
            .await;
            let published = store
                .publish_file_review(&editor, review.id, &review.digest, true)
                .await
                .unwrap();
            let db = Store::from_pool(pool.clone()).await.unwrap();
            let hits = db
                .search_knowledge(
                    &reader,
                    KnowledgeQuery {
                        query: "departure".into(),
                        collection_id: Some(collection),
                        limit: None,
                    },
                )
                .await
                .unwrap();
            assert_eq!(hits.len(), 2);
            withheld(&db, &reader, &old).await;
            old.clear();

            let mut seen = std::collections::BTreeSet::new();
            for hit in hits {
                assert!(unique.insert(hit.citation_id));
                let checked = db
                    .citation_with_position(&reader, hit.citation_id, true)
                    .await
                    .unwrap();
                assert_eq!(checked.hit, hit);
                assert_eq!(hit.object_id, published.object_id);
                assert_eq!(hit.revision, i64::from(epoch) + 1);
                assert_eq!(hit.excerpt, "Bay departure");
                let file = checked.file.unwrap();
                assert_eq!(file["sha256"], info.sha256);
                assert_eq!(file["format"], format);
                assert_eq!(file["locations"].as_array().unwrap().len(), 1);
                let location = &file["locations"][0];
                let record = location["extracted"]["record"].as_u64().unwrap() as usize;
                assert!(seen.insert(record));
                let expected = &projection.records[record - 1];
                assert_eq!(location["locator"], expected.locator);
                assert_eq!(location["region"], json!(expected.region));
                assert_eq!(location["time_ms"], json!(expected.time_ms));
                assert_eq!(
                    location["confidence_percent"],
                    json!(expected.confidence_percent)
                );
                assert_eq!(
                    location["extracted"],
                    json!({"record":record,"start_byte":0,"end_byte":13})
                );
                old.push(hit.citation_id);
            }
        }
        let generation = store
            .set_collection_grant(&editor, collection, generation, person, None)
            .await
            .unwrap();
        withheld(&store, &reader, &old).await;
        store
            .set_collection_grant(&editor, collection, generation, person, grant())
            .await
            .unwrap();
        for &id in &old {
            let hit = store
                .citation_with_position(&reader, id, true)
                .await
                .unwrap()
                .hit;
            assert_eq!(hit.revision, 2);
            assert_eq!(hit.citation_id, id);
        }
    }
    assert_eq!(unique.len(), 36);
}
