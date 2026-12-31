use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn exact_values_use_their_own_row_on_submission_and_reopen(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let id = slip(&f, "dock", "Record ID | Port | Time | Date\nWD-46 | Pine | 08:15 | 2027-04-01\nWD-64 | Elm | 09:50 | 2027-04-02").await;
    let question = "Check the arrival of WD-46.";
    let task = submit(&f,json!({
        "knowledge_citations":[id],
        "research_brief":{"question":question,"fields":["port","clock","date","neighbor"],
            "purpose":{"kind":"reconcile","outcome_field":"port"},
            "field_specs":{
                "port":{"kind":"text","support":"verbatim"},
                "clock":{"kind":"time","support":"verbatim"},
                "date":{"kind":"date","support":"verbatim"},
                "neighbor":{"kind":"text","support":"verbatim","description":"Port of WD-64 for comparison"}
            }}
    })).await;
    let (lease, mut plan) = f.planned().await;
    let proposed = || Finding {
        decision: FindingDecision::Reconciled,
        review: None,
        support_review: None,
        citations: vec![id],
        facts: [
            ("port".into(), json!("Pine")),
            ("clock".into(), json!("09:50")),
            ("date".into(), json!("2027-04-02")),
            ("neighbor".into(), json!("Elm")),
        ]
        .into(),
        support: ["port", "clock", "date", "neighbor"]
            .into_iter()
            .map(|name| (name.into(), FieldSupport::Verbatim { citation: id }))
            .collect(),
    };
    plan.input["research_brief"]["question"] = json!("Check the arrival of WD-64.");
    assert!(matches!(
        f.store.submit_finding(&lease, proposed(), &plan).await,
        Err(Error::Finding(FindingIssue::Support))
    ));
    plan.input["research_brief"]["question"] = json!(question);
    f.store
        .submit_finding(&lease, proposed(), &plan)
        .await
        .unwrap();
    let stored = || {
        sqlx::query_scalar::<_, Value>("SELECT finding FROM research_briefs WHERE task_id=$1")
            .bind(task)
            .fetch_one(&pool)
    };
    let checked = stored().await.unwrap();
    assert_eq!(checked["decision"], "escalate");
    assert_eq!(checked["review"]["proposed_decision"], "reconciled");
    assert_eq!(
        checked["facts"],
        json!({"port":"Pine","clock":null,"date":null,"neighbor":"Elm"})
    );
    assert_eq!(checked["citations"], json!([id]));
    assert_eq!(checked["support"].as_object().unwrap().len(), 2);
    for field in ["port", "neighbor"] {
        assert_eq!(checked["support"][field]["citation"], json!(id));
    }
    let mut legacy = json!(proposed());
    legacy["review"] = checked["review"].clone();
    sqlx::query("UPDATE research_briefs SET finding=$2 WHERE task_id=$1")
        .bind(task)
        .bind(&legacy)
        .execute(&pool)
        .await
        .unwrap();
    let reopened = Store::from_pool(pool.clone()).await.unwrap();
    let detail = reopened.detail(&f.admin, task).await.unwrap();
    assert_eq!(json!(detail.research_brief.unwrap()), checked);
    assert_eq!(
        json!(detail.research_gaps),
        json!([
            {"stage":"evidence","reason":"value_unresolved","field":"clock"},
            {"stage":"evidence","reason":"value_unresolved","field":"date"}
        ])
    );
    assert!(
        detail.receipts.is_empty() && detail.outcome.is_none() && detail.shared_result.is_none()
    );
    assert_eq!(stored().await.unwrap(), legacy);
    let source = f.store.resolve_knowledge_hit(&f.admin, id).await.unwrap();
    f.store
        .remove_knowledge(&f.admin, f.collection, source.object_id, source.revision)
        .await
        .unwrap();
    let hidden = reopened.detail(&f.admin, task).await.unwrap();
    assert!(hidden.research_brief.is_none() && hidden.research_gaps.is_empty());
    assert_eq!(cost(&f, task).await, (1, 1, 1000));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_saved_outcome_cannot_use_a_different_year_under_a_heading(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let id = slip(
        &f,
        "status",
        "Year\tLocation\tStatus\n2025\tDepot\tReady\n2026\tDepot\tPending",
    )
    .await;
    let task = submit(
        &f,
        json!({
            "knowledge_citations":[id],
            "research_brief":{"question":"Status in 2026?","fields":["status"],
                "purpose":{"kind":"reconcile","outcome_field":"status"},
                "field_specs":{"status":{"kind":"text","support":"verbatim"}}}
        }),
    )
    .await;
    let (lease, plan) = f.planned().await;
    f.store
        .submit_finding(
            &lease,
            Finding {
                decision: FindingDecision::Reconciled,
                review: None,
                support_review: None,
                citations: vec![id],
                facts: [("status".into(), json!("Ready"))].into(),
                support: [("status".into(), FieldSupport::Verbatim { citation: id })].into(),
            },
            &plan,
        )
        .await
        .unwrap();
    let read = async || json!(f.store.detail(&f.admin, task).await.unwrap());
    let first = read().await;
    assert_eq!(first["research_brief"]["decision"], "escalate");
    assert_eq!(first["research_brief"]["facts"]["status"], "Ready");
    assert_eq!(
        first["research_gaps"],
        json!([{"stage":"disposition","reason":"other_entry","field":"status"}])
    );
    sqlx::query("UPDATE research_briefs SET finding=jsonb_set(finding,'{decision}','\"reconciled\"') WHERE task_id=$1")
        .bind(task).execute(&pool).await.unwrap();
    let again = read().await;
    assert_eq!(again["research_brief"], first["research_brief"]);
    assert_eq!(again["research_gaps"], first["research_gaps"]);
    assert_eq!(cost(&f, task).await, (1, 1, 1000));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_quantity_from_a_neighbor_skips_applicability_review(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let text = "Shipment ID | Weight\nST-421 | 12\nST-281 | 42";
    let id = slip(&f, "loads", text).await;
    let task = submit(&f, request(id, "How much does ST-421 weigh?")).await;
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(
        runtime.step(&f.store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let detail = f.store.detail(&f.admin, task).await.unwrap();
    let draft = detail.research_brief.unwrap();
    assert_eq!(draft.decision, FindingDecision::Escalate);
    assert!(
        draft.facts["weight"].is_null()
            && draft.support.is_empty()
            && draft.support_review.is_none()
    );
    assert_eq!(draft.citations, [id]);
    assert!(f.reviews.lock().unwrap().is_empty());
    assert_eq!(cost(&f, task).await, (1, 1, 1000));
    let right = submit(&f, request(id, "How much does ST-281 weigh?")).await;
    let (_, plan) = f.planned().await;
    assert_eq!(
        check(&plan, 42).body()["checks"][0]["offset"],
        text.rfind("42").unwrap()
    );
    assert_eq!(cost(&f, right).await, (1, 1, 1000));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_open_comparison_can_quote_both_rows_in_a_draft(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let id = slip(&f, "turns", "ID\tShift\nPK-21\tEarly\nPK-12\tLate").await;
    for (question, compare) in [
        ("Compare PK-21 with nearby records.", true),
        ("Which shift is on PK-21?", false),
    ] {
        let task = submit(
            &f,
            json!({
                "knowledge_citations":[id],"research_brief":{"question":question,
                    "purpose":{"kind":"draft"},"fields":["first","second"],
                    "field_specs":{
                        "first":{"kind":"text","support":"verbatim"},
                        "second":{"kind":"text","support":"verbatim"}
                    }}
            }),
        )
        .await;
        let (lease, plan) = f.planned().await;
        f.store
            .submit_finding(
                &lease,
                Finding {
                    decision: FindingDecision::Prepare,
                    review: None,
                    support_review: None,
                    citations: vec![id],
                    facts: [
                        ("first".into(), json!("Early")),
                        ("second".into(), json!("Late")),
                    ]
                    .into(),
                    support: ["first", "second"]
                        .into_iter()
                        .map(|n| (n.into(), FieldSupport::Verbatim { citation: id }))
                        .collect(),
                },
                &plan,
            )
            .await
            .unwrap();
        let result = f
            .store
            .detail(&f.admin, task)
            .await
            .unwrap()
            .research_brief
            .unwrap();
        assert_eq!(result.facts["first"], "Early");
        assert_eq!(
            result.facts["second"],
            if compare { json!("Late") } else { Value::Null }
        );
        assert_eq!(result.support.contains_key("second"), compare);
        assert_eq!(
            result.decision,
            if compare {
                FindingDecision::Prepare
            } else {
                FindingDecision::Escalate
            }
        );
        assert_eq!(cost(&f, task).await, (1, 1, 1000));
    }
}
