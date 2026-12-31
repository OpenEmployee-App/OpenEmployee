use super::*;

async fn setup(pool: sqlx::PgPool, endpoint: &str) -> (Store, Human, Uuid, Uuid) {
    let (store, admin, seat, old) = guidance::setup(pool, endpoint).await;
    store.cancel(&admin, old, 1).await.unwrap();
    let settings = store.research_settings(&admin, seat).await.unwrap();
    let mut cfg = json!({"role_digest":settings["role_digest"],"revision":settings["revision"],
        "policy":settings["policy"]});
    assert!(cfg["policy"].get("review_packet_findings").is_none());
    cfg["policy"]["review_packet_findings"] = json!(true);
    assert!(matches!(
        store
            .configure_research(&admin, seat, serde_json::from_value(cfg.clone()).unwrap())
            .await,
        Err(Error::Invalid(_))
    ));
    cfg["policy"]["direct_brief_replies"] = json!(true);
    cfg["policy"]["guided_brief_replies"] = json!(true);
    cfg["policy"]["brief_reply_tokens"] = json!(8192);
    store
        .configure_research(&admin, seat, serde_json::from_value(cfg).unwrap())
        .await
        .unwrap();
    let input = json!({"research_brief":{"question":"What is the receiving identifier?",
        "fields":["code"],"review_packet":true,"field_specs":{"code":{"kind":"record_id"}}}});
    let task = store
        .submit(
            &admin,
            seat,
            "Delivery check",
            input,
            "delivery-double-check",
        )
        .await
        .unwrap()
        .id;
    (store, admin, seat, task)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn packet_review_pins_the_accepting_call_without_granting_authority(pool: sqlx::PgPool) {
    let app = Router::new().route("/model",post(|Json(body): Json<Value>|async move {
        let request:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        let review=request.get("candidate_for_review");
        assert!(!body.to_string().contains("review_packet_findings"));
        if let Some(candidate)=review {
            assert_eq!(candidate["facts"]["code"],"BK-54");
            assert_eq!(candidate["citations"],json!(["P1"]));
            assert!(candidate.get("evidence_index").is_none());
        }
        let answer=json!({"evidence_index":{"applicable_terms":[],"changes_and_exceptions":[],
                "events":[],"needed_for_decision":["P1"],"fields":{"F1":{"records":["P1"],"value_or_exact_equation":null}}},
            "reply":{"kind":"brief","decision":if review.is_some(){"reconciled"}else{"escalate"},
                "F1":if review.is_some(){"IN-81"}else{"BK-54"},"citations":["P1"]}});
        Json(json!({"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}],
            "usage":{"prompt_tokens":180,"completion_tokens":260}}))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, _, task) = setup(pool.clone(), &endpoint).await;
    let runtime = Runtime::new(std::time::Duration::from_secs(5)).unwrap();
    assert_eq!(
        runtime.step(&store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let detail = store.detail(&admin, task).await.unwrap();
    let draft = detail.research_brief.expect("reviewed draft");
    assert_eq!(draft.facts["code"], "IN-81");
    assert_eq!(draft.decision, FindingDecision::Escalate);
    assert!(detail.receipts.is_empty() && detail.outcome.is_none());
    let calls: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT reservation_id,status FROM model_calls ORDER BY started_at")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0].0, calls[1].0);
    assert!(calls.iter().all(|(_, status)| status == "success"));
    let (accepted,details):(Uuid,Value)=sqlx::query_as("SELECT b.reservation_id,h.detail
        FROM research_briefs b JOIN history h ON h.task_id=b.task_id AND h.event='model.call_reserved'
        AND h.detail->>'reservation_id'=b.reservation_id::text WHERE b.task_id=$1").bind(task)
        .fetch_one(&pool).await.unwrap();
    assert_eq!(accepted, calls[1].0);
    assert_eq!(details["packet_review_for"], json!(calls[0].0));
    assert!(!details.to_string().contains("BK-54"));
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn only_the_accepted_reading_can_raise_a_private_citation_notice(pool: sqlx::PgPool) {
    let app = Router::new().route("/model",post(|Json(body): Json<Value>|async move {
        let request:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        let correcting = request["request"]["research_brief"]["question"].as_str().unwrap().contains("second shipment");
        let review = request.get("candidate_for_review").is_some();
        let sources = request["knowledge"]["passages"].as_array().unwrap();
        assert_eq!(sources.len(), 2);
        let row = |text: &str| sources.iter().find(|s| s["text"].as_str().unwrap().contains(text)).unwrap()["citation"].clone();
        let delivery = row("IN-81");
        let rule = row("Dispatch procedure");
        let citations = if review == correcting { json!([delivery,rule]) } else { json!([delivery]) };
        let answer = json!({"evidence_index":{"applicable_terms":["Private note"],"changes_and_exceptions":[],
                "events":[],"needed_for_decision":[rule],"fields":{"F1":{"records":[delivery],"value_or_exact_equation":null}}},
            "reply":{"kind":"brief","decision":"prepare","F1":"IN-81","citations":citations}});
        Json(json!({"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}],
            "usage":{"prompt_tokens":180,"completion_tokens":260}}))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, seat, first) = setup(pool.clone(), &endpoint).await;
    let collection: Uuid =
        sqlx::query_scalar("SELECT id FROM knowledge_collections WHERE label='Deliveries'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let rule = store
        .publish_knowledge(
            &admin,
            collection,
            0,
            KnowledgeDocument {
                external_id: "procedure".into(),
                title: "Receiving".into(),
                source_revision: "1".into(),
                authority: openemployee_store::KnowledgeUse::Procedure,
                url: None,
                effective_from: None,
                effective_until: None,
                records: vec![openemployee_store::KnowledgeRecord {
                    locator: "Dock".into(),
                    text: "Dispatch procedure: use the receiving identifier.".into(),
                }],
            },
        )
        .await
        .unwrap();
    let runtime = Runtime::new(std::time::Duration::from_secs(5)).unwrap();
    let second = store.submit(&admin,seat,"Second delivery",json!({"research_brief":{
        "question":"What is the receiving identifier for the second shipment?","fields":["code"],
        "review_packet":true,"field_specs":{"code":{"kind":"record_id"}}
    }}),"second-shipment").await.unwrap().id;
    for (task, notice, count) in [(first, Some("decision"), 1), (second, None, 2)] {
        assert_eq!(
            runtime.step(&store, None).await.unwrap(),
            Step::Held { task_id: task }
        );
        let reopened = Store::from_pool(pool.clone()).await.unwrap();
        let detail = reopened.detail(&admin, task).await.unwrap();
        assert_eq!(detail.research_selection, notice);
        assert!(json!(&detail).get("research_selection").is_none());
        let accepted = detail.research_brief.unwrap();
        assert_eq!(accepted.citations.len(), count);
        assert_eq!(accepted.decision, FindingDecision::Prepare);
        assert_eq!(accepted.facts["code"], "IN-81");
        assert!(detail.receipts.is_empty() && detail.outcome.is_none());
        let events: Vec<Value> = sqlx::query_scalar(
            "SELECT detail FROM history WHERE task_id=$1
            AND (detail ? 'packet_review_for' OR event='knowledge.finding_submitted') ORDER BY seq",
        )
        .bind(task)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0]["packet_selection"].as_str(),
            if task == first {
                None
            } else {
                Some("decision")
            }
        );
        assert_eq!(events[1]["packet_selection"].as_str(), notice);
        assert!(!json!(events).to_string().contains("Private note"));
    }
    store
        .remove_knowledge(&admin, collection, rule.object_id, 1)
        .await
        .unwrap();
    let hidden = store.detail(&admin, first).await.unwrap();
    assert!(hidden.research_selection.is_none() && hidden.research_brief.is_none());
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn packet_review_store_preserves_either_escalation_after_reopening(pool: sqlx::PgPool) {
    use FindingDecision::{Escalate, Prepare, Reconciled};
    let (store, admin, seat, first) = setup(pool.clone(), "http://127.0.0.1:9/model").await;
    for (n, (original, final_answer, expected)) in [
        (Escalate, Reconciled, Escalate),
        (Escalate, Prepare, Escalate),
        (Prepare, Escalate, Escalate),
        (Prepare, Prepare, Prepare),
        (Reconciled, Reconciled, Reconciled),
    ]
    .into_iter()
    .enumerate()
    {
        let task = if n == 0 {
            first
        } else {
            store
                .submit(
                    &admin,
                    seat,
                    "Delivery check",
                    json!({"research_brief":{
                        "question":"What is the receiving identifier?", "fields":["code"],
                        "review_packet":true,"field_specs":{"code":{"kind":"record_id"}}
                    }}),
                    &format!("review-decision-{n}"),
                )
                .await
                .unwrap()
                .id
        };
        let lease = store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), task);
        let mut plan = store.plan_live(&lease).await.unwrap();
        let call = store
            .start_model_call(plan.model.id, CallOrigin::Task(plan.reservation))
            .await
            .unwrap();
        store
            .finish_model_call(call, CallStatus::Success, None, None)
            .await
            .unwrap();
        let candidate = json!({"facts":{"code":"BK-54"},"citations":["P1"],"decision":original});
        if n == 0 {
            let id = plan.reservation;
            for (field, invalid) in [
                ("decision", json!("not_a_decision")),
                ("citations", json!([])),
                ("citations", json!(["P2"])),
                ("citations", json!(["P1", "P1"])),
                ("facts", json!({"other":"IN-81"})),
                ("facts", json!({"code":{"value":"IN-81"}})),
                ("extra", json!("authorize")),
            ] {
                let mut bad = candidate.clone();
                bad[field] = invalid;
                assert!(matches!(
                    store.reserve_packet_review(&lease, &mut plan, &bad).await,
                    Err(Error::Finding(_))
                ));
                assert_eq!(plan.reservation, id);
            }
        }
        store
            .reserve_packet_review(&lease, &mut plan, &candidate)
            .await
            .unwrap();
        let call = store
            .start_model_call(plan.model.id, CallOrigin::Task(plan.reservation))
            .await
            .unwrap();
        store
            .finish_model_call(call, CallStatus::Success, None, None)
            .await
            .unwrap();
        let reopened = Store::from_pool(pool.clone()).await.unwrap();
        let finding = Finding {
            decision: final_answer,
            review: None,
            support_review: None,
            facts: [("code".into(), json!("IN-81"))].into(),
            citations: vec![plan.brief_context().unwrap().1["P1"]],
            support: Default::default(),
        };
        reopened
            .submit_finding(&lease, finding, &plan)
            .await
            .unwrap();
        let detail = reopened.detail(&admin, task).await.unwrap();
        let saved = detail.research_brief.unwrap();
        assert_eq!(saved.decision, expected);
        assert_eq!(saved.facts["code"], "IN-81");
        assert!(detail.receipts.is_empty() && detail.outcome.is_none());
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM model_reservations WHERE task_id=$1")
                .bind(task)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count, 2);
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn packet_review_rejects_unmetered_changed_stale_and_repeated_submissions(
    pool: sqlx::PgPool,
) {
    let (store, admin, _, task) = setup(pool.clone(), "http://127.0.0.1:9/model").await;
    let lease = store.claim_live().await.unwrap().unwrap();
    let mut plan = store.plan_live(&lease).await.unwrap();
    let original = plan.reservation;
    let candidate = json!({"facts":{"code":"BK-54"},"citations":["P1"],"decision":"prepare"});
    assert!(
        store
            .reserve_packet_review(&lease, &mut plan, &candidate)
            .await
            .is_err()
    );
    let call = store
        .start_model_call(plan.model.id, CallOrigin::Task(original))
        .await
        .unwrap();
    store
        .finish_model_call(call, CallStatus::Success, None, None)
        .await
        .unwrap();
    let actual = plan.knowledge.clone();
    plan.knowledge.as_mut().unwrap()["passages"][0]["text"] = json!("Replaced");
    assert!(
        store
            .reserve_packet_review(&lease, &mut plan, &candidate)
            .await
            .is_err()
    );
    plan.knowledge = actual;
    let id = plan.brief_context().unwrap().1["P1"];
    let draft = || Finding {
        decision: FindingDecision::Prepare,
        review: None,
        support_review: None,
        facts: [("code".into(), json!("BK-54"))].into(),
        citations: vec![id],
        support: Default::default(),
    };
    assert!(store.submit_finding(&lease, draft(), &plan).await.is_err());
    store
        .reserve_packet_review(&lease, &mut plan, &candidate)
        .await
        .unwrap();
    let review = plan.reservation;
    assert!(store.submit_finding(&lease, draft(), &plan).await.is_err());
    plan.reservation = original;
    assert!(
        store
            .reserve_packet_review(&lease, &mut plan, &candidate)
            .await
            .is_err()
    );
    plan.reservation = review;
    let call = store
        .start_model_call(plan.model.id, CallOrigin::Task(review))
        .await
        .unwrap();
    store
        .finish_model_call(call, CallStatus::Success, None, None)
        .await
        .unwrap();
    assert!(
        store
            .reserve_packet_review(&lease, &mut plan, &candidate)
            .await
            .is_err()
    );
    store.cancel(&admin, task, 1).await.unwrap();
    assert!(store.submit_finding(&lease, draft(), &plan).await.is_err());
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM model_reservations WHERE task_id=$1")
        .bind(task)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn packet_review_cannot_exceed_the_approved_seat_ceiling(pool: sqlx::PgPool) {
    let (store, admin, seat, task) = setup(pool.clone(), "http://127.0.0.1:9/model").await;
    sqlx::query("UPDATE model_profiles SET profile=jsonb_set(profile,'{max_call_micros}','10')")
        .execute(&pool)
        .await
        .unwrap();
    store.company_budget(&admin, 20).await.unwrap();
    store
        .seat_budget(
            &admin,
            seat,
            openemployee_store::SeatBudget {
                daily_ceiling: 10,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let mut plan = store.plan_live(&lease).await.unwrap();
    let original = plan.reservation;
    let call = store
        .start_model_call(plan.model.id, CallOrigin::Task(original))
        .await
        .unwrap();
    store
        .finish_model_call(call, CallStatus::Success, None, None)
        .await
        .unwrap();
    let result = store
        .reserve_packet_review(
            &lease,
            &mut plan,
            &json!({"facts":{"code":"BK-54"},"decision":"prepare","citations":["P1"]}),
        )
        .await;
    assert!(matches!(
        result,
        Err(Error::Conflict(
            "reserved model spend would exceed a daily ceiling"
        ))
    ));
    assert_eq!(plan.reservation, original);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM model_reservations WHERE task_id=$1")
        .bind(task)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn packet_review_rechecks_withdrawal_between_reservation_and_dispatch(pool: sqlx::PgPool) {
    let (store, admin, _, task) = setup(pool.clone(), "http://127.0.0.1:9/model").await;
    let lease = store.claim_live().await.unwrap().unwrap();
    let mut plan = store.plan_live(&lease).await.unwrap();
    let call = store
        .start_model_call(plan.model.id, CallOrigin::Task(plan.reservation))
        .await
        .unwrap();
    store
        .finish_model_call(call, CallStatus::Success, None, None)
        .await
        .unwrap();
    let proposal = json!({"facts":{"code":"BK-54"},"decision":"prepare","citations":["P1"]});
    store
        .reserve_packet_review(&lease, &mut plan, &proposal)
        .await
        .unwrap();
    let (collection, object, revision): (Uuid, Uuid, i64) = sqlx::query_as(
        "SELECT collection_id,id,revision FROM knowledge_objects WHERE external_id='delivery'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    store
        .remove_knowledge(&admin, collection, object, revision)
        .await
        .unwrap();
    let reopened = Store::from_pool(pool.clone()).await.unwrap();
    assert!(
        reopened
            .start_model_call(plan.model.id, CallOrigin::Task(plan.reservation))
            .await
            .is_err()
    );
    let dispatched: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_calls m
        JOIN model_reservations r ON r.id=m.reservation_id WHERE r.task_id=$1",
    )
    .bind(task)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(dispatched, 1);
}
