use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn recheck_an_exact_copy_without_rewriting_the_earlier_draft(pool: sqlx::PgPool) {
    check_copy(pool, Source::Intact).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn another_visible_cell_does_not_restore_a_redacted_form(pool: sqlx::PgPool) {
    check_copy(pool, Source::Masked).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn one_piece_of_a_split_form_cannot_establish_any_copied_field(pool: sqlx::PgPool) {
    check_copy(pool, Source::Split).await;
}

enum Source {
    Intact,
    Masked,
    Split,
}

async fn check_copy(pool: sqlx::PgPool, source: Source) {
    let (store, admin, seat, task) =
        super::guidance::setup(pool.clone(), "http://127.0.0.1:1/model").await;
    let collection: Uuid =
        sqlx::query_scalar("SELECT id FROM knowledge_collections WHERE label='Deliveries'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let reviewer = store.add_employee(&admin, "Receiver").await.unwrap().id;
    store
        .add_membership(&admin, reviewer, team, "reviewer")
        .await
        .unwrap();
    let generation = store
        .set_collection_grant(
            &admin,
            collection,
            2,
            reviewer,
            Some(CollectionGrant {
                principal_id: reviewer,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    let member = store
        .authenticate(&store.employee_session(&admin, reviewer).await.unwrap())
        .await
        .unwrap();
    let mut text = "ID: CN-30\nDepot: Cove\nCount: 8\nOpen: No\nPaid: 0\nNote: Special".to_owned();
    match source {
        Source::Intact => (),
        Source::Split => text.push_str(&"x".repeat(5020)),
        Source::Masked => store
            .set_source_rules(
                &admin,
                seat,
                UpdateSources {
                    expected_revision: 0,
                    rules: serde_json::from_value(json!([{
                        "id":"mask","source":"knowledge.search","literal":"Special","mode":"redact"
                    }]))
                    .unwrap(),
                },
            )
            .await
            .map(|_| ())
            .unwrap(),
    }
    let doc = store
        .publish_knowledge(
            &admin,
            collection,
            0,
            KnowledgeDocument {
                external_id: "packages".into(),
                source_revision: "1".into(),
                title: "Receipts".into(),
                authority: openemployee_store::KnowledgeUse::Record,
                url: None,
                effective_from: None,
                effective_until: None,
                records: vec![openemployee_store::KnowledgeRecord {
                    locator: "Counter".into(),
                    text,
                }],
            },
        )
        .await
        .unwrap();
    let citation: Uuid = sqlx::query_scalar(
        "SELECT id FROM knowledge_passages WHERE object_id=$1 ORDER BY ordinal LIMIT 1",
    )
    .bind(doc.object_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let request = json!({"knowledge_citations":[citation],"research_brief":{
        "question":"Copy the requested fields from record CN-30.",
        "fields":["depot","count","open","paid"],
        "field_specs":{"open":{"kind":"boolean"},"count":{"kind":"integer"},"paid":{"kind":"number"}},
        "purpose":{"kind":"draft"}
    }});
    store
        .revise(&admin, task, 1, "Receipt", request)
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let plan = store.plan_live(&lease).await.unwrap();
    let shown = plan.knowledge.as_ref().unwrap()["passages"][0]["text"]
        .as_str()
        .unwrap();
    assert!(shown.contains("Depot: Cove") && shown.contains("Count: 8"));
    assert_eq!(shown.contains("Special"), !matches!(source, Source::Masked));
    let call = store
        .start_model_call(plan.model.id, CallOrigin::Task(plan.reservation))
        .await
        .unwrap();
    store
        .finish_model_call(call, CallStatus::Success, None, None)
        .await
        .unwrap();
    let proposed = json!({"depot":"Cove","count":9,"open":false,"paid":0});
    let draft: Finding = serde_json::from_value(json!({
        "decision":"prepare","facts":proposed,"citations":[citation]
    }))
    .unwrap();
    store.submit_finding(&lease, draft, &plan).await.unwrap();
    let saved = json!(store.detail(&member, task).await.unwrap());
    let finding = &saved["research_brief"];
    assert_eq!(finding["decision"], "escalate");
    assert_eq!(finding["review"]["proposed_decision"], "prepare");
    assert_eq!(finding["citations"], json!([citation]));
    assert!(finding.get("support").is_none());
    assert!(saved["outcome"].is_null() && saved["receipts"] == json!([]));
    if matches!(source, Source::Intact) {
        assert_eq!(
            finding["facts"],
            json!({"depot":"Cove","count":null,"open":false,"paid":0})
        );
        assert_eq!(
            saved["research_gaps"],
            json!([{"stage":"evidence","reason":"value_unresolved","field":"count"}])
        );
    } else {
        assert_eq!(
            finding["facts"],
            json!({"depot":null,"count":null,"open":null,"paid":null})
        );
    }
    let stored = async || {
        sqlx::query_scalar::<_, Value>("SELECT finding FROM research_briefs WHERE task_id=$1")
            .bind(task)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    assert_eq!(stored().await, *finding);
    let mut legacy = finding.clone();
    legacy["decision"] = json!("prepare");
    legacy["facts"] = proposed;
    sqlx::query("UPDATE research_briefs SET finding=$2 WHERE task_id=$1")
        .bind(task)
        .bind(&legacy)
        .execute(&pool)
        .await
        .unwrap();
    let reopened = Store::from_pool(pool.clone()).await.unwrap();
    let current = json!(reopened.detail(&member, task).await.unwrap());
    assert_eq!(current["research_brief"], *finding);
    assert_eq!(current["research_gaps"], saved["research_gaps"]);
    assert_eq!(stored().await, legacy);
    store
        .set_collection_grant(&admin, collection, generation, reviewer, None)
        .await
        .unwrap();
    let hidden = json!(reopened.detail(&member, task).await.unwrap());
    assert!(hidden.get("research_brief").is_none() && hidden.get("research_gaps").is_none());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}
