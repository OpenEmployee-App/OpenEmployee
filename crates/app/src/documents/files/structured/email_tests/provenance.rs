use super::*;
use openemployee_store::{
    CollectionGrant, Human, KnowledgeQuery, KnowledgeUse, Store,
    file::{FileMetadata, FileStart},
};
use serde_json::{Value, json};
use uuid::Uuid;

fn sample(code: &str) -> String {
    let visible = format!("Caf\u{e9} {code}");
    let quoted = format!("  {}", format!("Caf=C3=A9 {code} ").repeat(424));
    let nested = format!(
        concat!(
            "Content-Type: multipart/alternative; boundary=section\r\n\r\n",
            "--section\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n{}\r\n",
            "--section\r\nContent-Type: text/html\r\n\r\n<p>{}</p><p hidden>PRIVATE</p><p>{}</p>\r\n--section--"
        ),
        quoted, visible, visible
    );
    envelope(&[
        "Content-Type: text/plain; name=budget.txt\r\nContent-Disposition: inline\r\n\r\nPRIVATE",
        &nested,
        "Content-Type: message/rfc822\r\n\r\nSubject: PRIVATE\r\n\r\nPRIVATE",
    ])
    .replace("Subject: Receiving", &format!("Subject: {visible}"))
}

async fn publish(
    store: &Store,
    owner: &Human,
    collection: Uuid,
    revision: i64,
    source: &str,
) -> String {
    let digest = openemployee_domain::sha256(source.as_bytes());
    let FileStart::Extract(ticket) = store
        .begin_file_review(
            owner,
            collection,
            Uuid::new_v4(),
            FileMetadata {
                name: "manifest.eml".into(),
                format: "eml".into(),
                title: "Shipment approval".into(),
                authority: KnowledgeUse::Communication,
                sha256: digest.clone(),
                bytes: source.len(),
                external_id: "message/dispatch".into(),
                expected_revision: revision,
                allow_transcription: false,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected a new upload")
    };
    let review = store
        .save_file_review(owner, *ticket, extract(source).unwrap())
        .await
        .unwrap();
    assert!(
        !serde_json::to_string(&review.extraction)
            .unwrap()
            .contains("PRIVATE")
    );
    assert!(
        store
            .publish_file_review(owner, review.id, &review.digest, false)
            .await
            .is_err()
    );
    let publication = store
        .publish_file_review(owner, review.id, &review.digest, true)
        .await
        .unwrap();
    assert_eq!(publication.revision, revision + 1);
    digest
}

async fn passages(store: &Store, reader: &Human, collection: Uuid) -> Vec<Value> {
    let first = store
        .search_knowledge(
            reader,
            KnowledgeQuery {
                query: "Shipment approval".into(),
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
    assert!(!grid.to_string().contains("PRIVATE"));
    grid["rows"].as_array().unwrap().clone()
}

fn id(row: &Value) -> Uuid {
    serde_json::from_value(row["passage"]["citation_id"].clone()).unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn nested_eml_resolves_repeated_text_only_on_the_approved_revision(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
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
    let digest = publish(&store, &owner, collection, 0, &sample("42")).await;
    let rows = passages(&store, &reader, collection).await;
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[1]["passage"]["excerpt"], rows[2]["passage"]["excerpt"]);
    assert_ne!(id(&rows[1]), id(&rows[2]));
    let unit = "Caf\u{e9} 42 ";
    let long = format!("  {}", unit.repeat(424));
    for (row, (part, field, locator, start)) in rows.iter().zip([
        (vec![], "Subject", "Message / Subject", 0),
        (vec![2, 1], "body", "Message / part 2 / part 1 / body", 2),
        (
            vec![2, 1],
            "body",
            "Message / part 2 / part 1 / body",
            2 + unit.len() * 200,
        ),
        (vec![2, 2], "html", "Message / part 2 / part 2 / text 1", 0),
        (vec![2, 2], "html", "Message / part 2 / part 2 / text 2", 0),
    ]) {
        let source = if field == "body" {
            long.as_str()
        } else {
            unit.trim()
        };
        let checked = store.checked_citation(&reader, id(row)).await.unwrap();
        let proof = checked.file.unwrap();
        assert_eq!(proof["sha256"], digest);
        assert_eq!(proof["locations"].as_array().unwrap().len(), 1);
        let location = &proof["locations"][0];
        assert_eq!(location["locator"], locator);
        assert_eq!(checked.hit.locator, locator);
        assert!(location.get("passage_ordinal").is_none());
        let end = start + checked.hit.excerpt.len();
        assert_eq!(
            location["email"],
            json!({"part":part,"field":field,"start_byte":start,"end_byte":end})
        );
        assert_eq!(&source[start..end], checked.hit.excerpt);
        let position = start + row["numbers"][0]["offset"].as_u64().unwrap() as usize;
        assert_eq!(&source[position..position + 2], "42");
    }
    store
        .set_collection_grant(&owner, collection, generation, member, None)
        .await
        .unwrap();
    for row in &rows {
        assert!(store.checked_citation(&reader, id(row)).await.is_err());
    }
    let current = passages(&store, &owner, collection).await;
    let next = publish(&store, &owner, collection, 1, &sample("43")).await;
    assert_ne!(digest, next);
    for row in current {
        assert!(store.checked_citation(&owner, id(&row)).await.is_err());
    }
    let newer = passages(&store, &owner, collection).await;
    let subject = id(&newer[0]);
    assert_eq!(newer[0]["passage"]["excerpt"], "Caf\u{e9} 43");
    assert_eq!(
        store.file_provenance(&owner, subject).await.unwrap()["sha256"],
        next
    );
    // Recreate the previous per-record metadata for this disposable fixture.
    sqlx::query(
        "UPDATE knowledge_file_provenance f SET locators=(
        SELECT jsonb_agg(DISTINCT (x - 'passage_ordinal' - 'email'))
        FROM jsonb_array_elements(f.locators) x) WHERE file_digest=$1",
    )
    .bind(next)
    .execute(&pool)
    .await
    .unwrap();
    let legacy = store.file_provenance(&owner, subject).await.unwrap();
    assert_eq!(legacy["locations"][0]["locator"], "Message / Subject");
    assert!(legacy["locations"][0].get("email").is_none());
}
