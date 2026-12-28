use super::*;
use openemployee_store::{KnowledgeRecord, KnowledgeUse};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn question_evidence_uses_current_visible_records_and_keeps_the_title(pool: sqlx::PgPool) {
    let (store, admin, _, task) = guidance::setup(pool.clone(), "http://127.0.0.1:1/model").await;
    let shared: Uuid =
        sqlx::query_scalar("SELECT id FROM knowledge_collections WHERE label='Deliveries'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let private = store
        .create_collection(&admin, Uuid::new_v4(), "Managers")
        .await
        .unwrap();
    for (collection, revision, text) in [
        (shared, 0, "Old code: ZZ-99"),
        (shared, 1, "New code: AC-43"),
        (private, 0, "Private code: QT-75"),
    ] {
        store
            .publish_knowledge(
                &admin,
                collection,
                revision,
                KnowledgeDocument {
                    external_id: "SHIP-785".into(),
                    title: "Intake".into(),
                    source_revision: (revision + 1).to_string(),
                    authority: KnowledgeUse::Record,
                    url: None,
                    effective_from: None,
                    effective_until: None,
                    records: vec![KnowledgeRecord {
                        locator: "Log".into(),
                        text: text.into(),
                    }],
                },
            )
            .await
            .unwrap();
    }
    let question = format!(
        "{}Which code is on (ship-785)? Check SHIP-785.",
        "Please verify. ".repeat(50)
    );
    store
        .revise(
            &admin,
            task,
            1,
            "Delivery",
            json!({"research_brief":{
                "question":question,"fields":["code"]
            }}),
        )
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let plan = store.plan_live(&lease).await.unwrap();
    let (context, labels) = plan.brief_context().unwrap();
    let texts: Vec<_> = context["passages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["text"])
        .collect();
    assert_eq!(
        texts,
        vec!["New code: AC-43", "Booking BK-54. Received under IN-81."]
    );
    assert_eq!(labels.len(), 2);
    assert_eq!(context["searches_remaining"], 3);
    assert_eq!(context["opens_remaining"], 6);
    let receipts: Vec<i32> = sqlx::query_scalar("SELECT hits FROM knowledge_queries")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(receipts, [2]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn question_evidence_uses_prose_but_never_a_masked_question(pool: sqlx::PgPool) {
    let (store, admin, seat, task) = guidance::setup(pool, "http://127.0.0.1:1/model").await;
    let input = json!({"research_brief":{"question":"Which booking arrived at the dock?","fields":["code"]}});
    store
        .revise(&admin, task, 1, "Report", input)
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let plan = store.plan_live(&lease).await.unwrap();
    assert_eq!(
        plan.brief_context().unwrap().0["passages"][0]["title"],
        "Delivery"
    );
    store
        .set_source_rules(
            &admin,
            seat,
            UpdateSources {
                expected_revision: 0,
                rules: serde_json::from_value(json!([
                    {"id":"mask","source":"human.request","literal":"booking","mode":"redact"}
                ]))
                .unwrap(),
            },
        )
        .await
        .unwrap();
    let next = store.plan_live(&lease).await.unwrap();
    assert!(next.input.to_string().contains("[redacted]"));
    assert!(next.brief_context().unwrap().1.is_empty());
}
