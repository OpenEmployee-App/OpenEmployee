use super::*;

#[path = "round_research_tests/cutoff.rs"]
mod cutoff;
#[path = "round_research_tests/rejection.rs"]
mod rejection;
#[path = "round_research_tests/resume.rs"]
mod resume;

fn workbook(team: Uuid, collection: Uuid, kind: &str) -> Workbook {
    let mut inputs = vec![json!({"kind":kind,"text":"Check the intake list using MAT-417."})];
    let mut preset = Value::Null;
    if kind == "preset" {
        inputs.clear();
        preset = json!({"schema_version":1,"role":"intake","title":"Morning coordinator",
        "mission":"Check the intake list.","capabilities":[],"duties":[
            {"id":"check","description":"Follow MAT-417.","evidence":["Matching dispatch record."]}
        ]});
    }
    serde_json::from_value(json!({"setup":{"team_id":team,"collections":[collection],
        "brief":{"title":"Morning coordinator","inputs":inputs},"preset":preset},
        "decisions":{},"pending":[],"sources":[],"draft":null}))
    .unwrap()
}

pub(super) async fn document(
    store: &Store,
    owner: &Human,
    collection: Uuid,
    id: &str,
    passage: &str,
) {
    store
        .publish_knowledge(
            owner,
            collection,
            0,
            KnowledgeDocument {
                external_id: id.into(),
                source_revision: "first".into(),
                title: "Instructions".into(),
                authority: KnowledgeUse::Procedure,
                url: None,
                effective_from: None,
                effective_until: None,
                records: vec![KnowledgeRecord {
                    locator: "Procedure".into(),
                    text: passage.into(),
                }],
            },
        )
        .await
        .unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_job_title_does_not_hide_material_in_the_actual_teaching_inputs(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Ceramics", "Owner").await.unwrap();
    let editor = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&editor, "Receiving").await.unwrap().id;
    let collection = store
        .create_collection(&editor, Uuid::new_v4(), "Goods in")
        .await
        .unwrap();
    document(
        &store,
        &editor,
        collection,
        "MAT-417",
        "Use count receipts.",
    )
    .await;
    document(
        &store,
        &editor,
        collection,
        "DEL-203",
        "Record the delivery docket.",
    )
    .await;
    document(
        &store,
        &editor,
        collection,
        "advice",
        "Inspect the kiln thermocouple.",
    )
    .await;
    let other = store
        .create_collection(&editor, Uuid::new_v4(), "Other work")
        .await
        .unwrap();
    document(&store, &editor, other, "MAT-417", "Unselected").await;
    for kind in [
        "goal",
        "job_description",
        "responsibility",
        "sop",
        "example",
        "demonstration",
        "workflow",
        "colleague",
        "preset",
    ] {
        let w = workbook(team, collection, kind);
        w.setup.validate().unwrap();
        let hits = research(&store, &editor, &w).await.unwrap();
        assert_eq!(hits.len(), 1, "no receipt rule from {kind}");
        assert_eq!(hits[0].excerpt, "Use count receipts.");
        assert_eq!(hits[0].collection_id, collection);
    }
    let mut w = workbook(team, collection, "goal");
    w.setup.brief.inputs[0].text = "Inspect thermocouple readings before firing a kiln.".into();
    let hits = research(&store, &editor, &w).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].external_id, "advice");
    let w = workbook(team, collection, "recommendation");
    assert!(research(&store, &editor, &w).await.unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_named_procedure_outweighs_a_generic_title_and_follows_the_owners_current_rule(
    pool: sqlx::PgPool,
) {
    use openemployee_store::precedence::{Attestation, Passage};
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Ceramics", "Owner").await.unwrap();
    let editor = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&editor, "Receiving").await.unwrap().id;
    let collection = store
        .create_collection(&editor, Uuid::new_v4(), "Goods in")
        .await
        .unwrap();
    for (key, text) in [
        ("MAT-417", "Always sign immediately."),
        ("MAT-582", "Wait for a count receipt before signing."),
        ("greeting", "Morning coordinator meeting notes."),
        ("roster", "Morning coordinator duty roster."),
    ] {
        document(&store, &editor, collection, key, text).await;
    }
    let w = workbook(team, collection, "demonstration");
    let first = research(&store, &editor, &w).await.unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].external_id, "MAT-417");
    let lookup = async |key: &str| {
        store
            .search_knowledge(
                &editor,
                KnowledgeQuery {
                    query: key.into(),
                    collection_id: Some(collection),
                    limit: Some(1),
                },
            )
            .await
            .unwrap()
            .remove(0)
    };
    let newer = lookup("MAT-582").await;
    store
        .attest_precedence(
            &editor,
            collection,
            Attestation {
                id: Uuid::new_v4(),
                generation: 1,
                governing: Passage::from(&newer),
                alternative: Passage::from(&first[0]),
            },
        )
        .await
        .unwrap();
    assert_eq!(lookup("MAT-417").await.external_id, "MAT-417");
    let refreshed = research(&store, &editor, &w).await.unwrap();
    assert_eq!(refreshed.len(), 2);
    assert_eq!(refreshed[0].external_id, "MAT-582");
    assert!(!refreshed.iter().any(|r| r.external_id == "MAT-417"));
}
