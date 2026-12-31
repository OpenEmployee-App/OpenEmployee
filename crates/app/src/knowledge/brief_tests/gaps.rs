use super::*;
use openemployee_store::{Correction, FeedbackScope, FieldSupport};

enum Logs {
    BothCited,
    Unrelated,
    UnrelatedOmitted,
    Omitted,
    Unseen,
    MaskedScope,
    Governing,
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_copied_date_does_not_settle_conflicting_records_or_feed_the_interval(
    pool: sqlx::PgPool,
) {
    check_inspection_dates(pool, Logs::BothCited).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn other_items_and_periods_do_not_block_a_consistent_result(pool: sqlx::PgPool) {
    check_inspection_dates(pool, Logs::Unrelated).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn omitted_logs_for_other_items_and_periods_leave_the_answer_intact(pool: sqlx::PgPool) {
    check_inspection_dates(pool, Logs::UnrelatedOmitted).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_omitted_record_can_dispute_a_claim_without_becoming_a_citation(pool: sqlx::PgPool) {
    check_inspection_dates(pool, Logs::Omitted).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_unshown_record_cannot_influence_the_accepted_draft(pool: sqlx::PgPool) {
    check_inspection_dates(pool, Logs::Unseen).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_hidden_title_cannot_supply_the_scope_for_a_comparison(pool: sqlx::PgPool) {
    check_inspection_dates(pool, Logs::MaskedScope).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn only_the_current_governing_record_can_stand_alone(pool: sqlx::PgPool) {
    check_inspection_dates(pool, Logs::Governing).await;
}

async fn check_inspection_dates(pool: sqlx::PgPool, logs: Logs) {
    let (store, admin, seat, task) =
        super::guidance::setup(pool.clone(), "http://127.0.0.1:1/model").await;
    if matches!(logs, Logs::MaskedScope) {
        store.set_source_rules(&admin, seat, UpdateSources {
            expected_revision: 0, rules: serde_json::from_value(json!([{
                "id":"mask", "source":"knowledge.search", "literal":"Inspection", "mode":"redact"
            }])).unwrap(),
        }).await.unwrap();
    }
    let collection: Uuid =
        sqlx::query_scalar("SELECT id FROM knowledge_collections WHERE label='Deliveries'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let mut ids = Vec::new();
    let second = if matches!(logs, Logs::Unrelated | Logs::UnrelatedOmitted) {
        "2027-05-05"
    } else {
        "2027-05-06"
    };
    for (id, item, period, date) in [
        ("note", "XR-7", "May", "2027-05-05"),
        ("log", "XR-7", "May", second),
        ("copy", "XR-7", "May", "2027-05-05"),
        ("other-item", "XR-9", "May", "2027-05-06"),
        ("other-period", "XR-7", "June", "2027-05-06"),
    ] {
        let doc = store
            .publish_knowledge(
                &admin,
                collection,
                0,
                KnowledgeDocument {
                    external_id: id.into(),
                    source_revision: "v1".into(),
                    title: "Inspection".into(),
                    authority: openemployee_store::KnowledgeUse::Record,
                    url: None,
                    effective_from: None,
                    effective_until: None,
                    records: vec![openemployee_store::KnowledgeRecord {
                        locator: "Register".into(),
                        text: format!("Item: {item}\nOpened: 2027-05-01\nClosed: {date}\nPeriod: {period}\nSite: East"),
                    }],
                },
            )
            .await
            .unwrap();
        let citation: Uuid =
            sqlx::query_scalar("SELECT id FROM knowledge_passages WHERE object_id=$1")
                .bind(doc.object_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        ids.push(citation);
    }
    if matches!(logs, Logs::Governing) {
        use openemployee_store::precedence::{Attestation, Passage};
        let a = store.resolve_knowledge_hit(&admin, ids[0]).await.unwrap();
        let b = store.resolve_knowledge_hit(&admin, ids[1]).await.unwrap();
        store
            .attest_precedence(
                &admin,
                collection,
                Attestation {
                    id: Uuid::new_v4(),
                    generation: a.generation,
                    governing: Passage::from(&a),
                    alternative: Passage::from(&b),
                },
            )
            .await
            .unwrap();
    }
    let assigned = if matches!(logs, Logs::Unseen) {
        vec![ids[0], ids[2]]
    } else {
        ids.clone()
    };
    let input = json!({"knowledge_citations":assigned,"research_brief":{
        "question":"Compare the supplied entries.", "fields":["start","end","site"],
        "purpose":{"kind":"reconcile","outcome_field":"end"},
        "field_specs":{
            "start":{"kind":"date","support":"verbatim","source_label":"Opened"},
            "end":{"kind":"date","support":"verbatim","source_label":"Closed"},
            "site":{"kind":"text","support":"verbatim","source_label":"Site"}
        },
        "derived":{"elapsed":{"operator":"days_between","left":"start","right":"end","places":0}}
    }});
    store
        .revise(&admin, task, 1, "Milestones", input)
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let plan = store.plan_live(&lease).await.unwrap();
    let passages = plan.knowledge.as_ref().unwrap()["passages"]
        .as_array()
        .unwrap();
    assert_eq!(
        passages.iter().any(|p| p["citation"] == ids[1].to_string()),
        !matches!(logs, Logs::Unseen)
    );
    if matches!(logs, Logs::MaskedScope) {
        assert!(passages.iter().any(|p| p["title"] == "[redacted]"
            && p["text"].as_str().unwrap().contains("Closed: 2027-05-06")));
    }
    let call = store
        .start_model_call(plan.model.id, CallOrigin::Task(plan.reservation))
        .await
        .unwrap();
    store
        .finish_model_call(call, CallStatus::Success, None, None)
        .await
        .unwrap();
    let citations = if matches!(logs, Logs::BothCited | Logs::Unrelated) {
        ids.clone()
    } else {
        vec![ids[0]]
    };
    let draft = || Finding {
        decision: FindingDecision::Reconciled,
        review: None,
        support_review: None,
        facts: [
            ("start".into(), json!("2027-05-01")),
            ("end".into(), json!("2027-05-05")),
            ("site".into(), json!("East")),
        ]
        .into(),
        citations: citations.clone(),
        support: ["start", "end", "site"]
            .into_iter()
            .map(|name| (name.to_owned(), FieldSupport::Verbatim { citation: ids[0] }))
            .collect(),
    };
    // Never turn unsupported text into a seemingly legitimate comparison.
    let mut wrong = draft();
    wrong.facts.insert("end".into(), json!("2027-05-07"));
    assert!(matches!(
        store.submit_finding(&lease, wrong, &plan).await,
        Err(Error::Finding(FindingIssue::Support))
    ));
    if matches!(logs, Logs::Governing) {
        let mut older = draft();
        older.citations = vec![ids[1]];
        older.facts.insert("end".into(), json!("2027-05-06"));
        for support in older.support.values_mut() {
            *support = FieldSupport::Verbatim { citation: ids[1] };
        }
        assert!(matches!(
            store.submit_finding(&lease, older, &plan).await,
            Err(Error::Finding(FindingIssue::Governing))
        ));
    }
    store.submit_finding(&lease, draft(), &plan).await.unwrap();
    let detail = json!(store.detail(&admin, task).await.unwrap());
    let saved = &detail["research_brief"];
    assert_eq!(saved["review"]["proposed_decision"], "reconciled");
    assert_eq!(saved["citations"], json!(citations));
    if matches!(
        logs,
        Logs::Unrelated
            | Logs::UnrelatedOmitted
            | Logs::Governing
            | Logs::Unseen
            | Logs::MaskedScope
    ) {
        assert_eq!(saved["decision"], "reconciled");
        assert_eq!(saved["facts"]["elapsed"], "4");
        assert_eq!(saved["facts"]["end"], "2027-05-05");
        assert!(detail.get("research_gaps").is_none());
        return;
    }
    assert_eq!(saved["decision"], "escalate");
    assert_eq!(
        saved["facts"],
        json!({"site":"East","start":"2027-05-01","end":null,"elapsed":null})
    );
    assert!(saved["support"].get("end").is_none() && saved["support"].get("elapsed").is_none());
    assert_eq!(
        detail["research_labels"],
        json!({"start":"Opened","site":"Site"})
    );
    let gap = if matches!(logs, Logs::Omitted) {
        json!({"stage":"evidence","reason":"other_record_differs","field":"end","sources":{"cited":1,"other":ids[1]}})
    } else {
        json!({"stage":"evidence","reason":"values_differ","field":"end","sources":[1,2]})
    };
    assert_eq!(
        detail["research_gaps"],
        json!([
            gap,
            {"stage":"calculation","reason":"missing_input","field":"elapsed","inputs":["end"]}
        ])
    );
    assert_eq!(detail["receipts"], json!([]));
    assert!(detail["outcome"].is_null());

    // The pre-upgrade result included a closing date and an interval computed
    // from it. Readback must withhold both, without modifying the archive.
    let mut legacy = saved.clone();
    legacy["decision"] = json!("reconciled");
    legacy["facts"]["end"] = json!("2027-05-05");
    legacy["facts"]["elapsed"] = json!("4");
    legacy["support"]["end"] = json!({"kind":"verbatim", "citation":ids[0]});
    legacy["support"]["elapsed"] = json!({"kind":"derived", "operator":"days_between",
                                          "left":"start","right":"end","places":0});
    sqlx::query("UPDATE research_briefs SET finding=$2 WHERE task_id=$1")
        .bind(task)
        .bind(&legacy)
        .execute(&pool)
        .await
        .unwrap();
    let reopened = json!(store.detail(&admin, task).await.unwrap());
    assert_eq!(reopened["research_brief"], *saved);
    assert_eq!(reopened["research_gaps"], detail["research_gaps"]);
    let stored: Value = sqlx::query_scalar("SELECT finding FROM research_briefs WHERE task_id=$1")
        .bind(task)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, legacy);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn conflicting_labels_identify_only_current_cited_records(pool: sqlx::PgPool) {
    let (store, admin, _, task) =
        super::guidance::setup(pool.clone(), "http://127.0.0.1:1/model").await;
    let collection: Uuid =
        sqlx::query_scalar("SELECT id FROM knowledge_collections WHERE label='Deliveries'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let mut records = Vec::new();
    for (id, code) in [("A", "RC-22"), ("B", "RC-22"), ("C", "RC-24")] {
        let doc = store
            .publish_knowledge(
                &admin,
                collection,
                0,
                KnowledgeDocument {
                    external_id: id.into(),
                    source_revision: "v1".into(),
                    title: "Arrival".into(),
                    authority: openemployee_store::KnowledgeUse::Record,
                    url: None,
                    effective_from: None,
                    effective_until: None,
                    records: vec![openemployee_store::KnowledgeRecord {
                        locator: "Gate".into(),
                        text: format!("Receipt: {code}\nOrigin: East"),
                    }],
                },
            )
            .await
            .unwrap();
        records.push(doc.object_id);
    }
    let input = json!({"research_brief":{"question":"Check the arrival receipts.","fields":["code","origin"],
        "field_specs":{"code":{"kind":"record_id","support":"verbatim","source_label":"Receipt"},
            "origin":{"kind":"text","support":"verbatim","source_label":"Origin"}}}});
    store
        .revise(&admin, task, 1, "Arrival", input)
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let plan = store.plan_live(&lease).await.unwrap();
    let call = store
        .start_model_call(plan.model.id, CallOrigin::Task(plan.reservation))
        .await
        .unwrap();
    store
        .finish_model_call(call, CallStatus::Success, None, None)
        .await
        .unwrap();
    let mut citations = Vec::new();
    for object in &records {
        let id: Uuid = sqlx::query_scalar("SELECT id FROM knowledge_passages WHERE object_id=$1")
            .bind(object)
            .fetch_one(&pool)
            .await
            .unwrap();
        citations.push(id);
    }
    let draft = Finding {
        decision: FindingDecision::Escalate,
        review: None,
        support_review: None,
        facts: [("code".into(), Value::Null), ("origin".into(), Value::Null)].into(),
        citations,
        support: Default::default(),
    };
    store.submit_finding(&lease, draft, &plan).await.unwrap();
    let detail = async || serde_json::to_value(store.detail(&admin, task).await.unwrap()).unwrap();
    let first = detail().await;
    assert_eq!(
        first["research_gaps"],
        json!([
            {"stage":"evidence","reason":"values_differ","field":"code","sources":[1,3]},
            {"stage":"evidence","reason":"value_unresolved","field":"origin"}
        ])
    );
    assert!(first["research_brief"]["facts"]["code"].is_null());
    assert_eq!(first["receipts"], json!([]));
    assert!(first["outcome"].is_null());
    assert!(!first["research_gaps"].to_string().contains("RC-"));
    store
        .remove_knowledge(&admin, collection, records[2], 1)
        .await
        .unwrap();
    let stale = detail().await;
    assert!(stale.get("research_gaps").is_none() && stale.get("research_brief").is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn gaps_follow_the_current_assignment_evidence_and_actual_wait(pool: sqlx::PgPool) {
    let app=Router::new().route("/model",post(|Json(body):Json<Value>| async move {
        let ctx:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(ctx["knowledge"]["passages"][0]["text"], "Booking BK-54. Received under IN-81.");
        assert!(ctx.get("review_notes").is_none());
        let finding=json!({"kind":"brief","finding":{"decision":"escalate","facts":{"code":null},"citations":["P1"]}});
        Json(json!({"choices":[{"message":{"content":finding.to_string()}}]}))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, seat, task) = super::guidance::setup(pool.clone(), &endpoint).await;
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let collection: Uuid =
        sqlx::query_scalar("SELECT id FROM knowledge_collections WHERE label='Deliveries'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let member = store.add_employee(&admin, "Colleague").await.unwrap().id;
    store
        .add_membership(&admin, member, team, "member")
        .await
        .unwrap();
    let colleague = store
        .authenticate(&store.employee_session(&admin, member).await.unwrap())
        .await
        .unwrap();
    let generation = store
        .set_collection_grant(
            &admin,
            collection,
            2,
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
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(
        runtime.step(&store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let detail =
        async |who: &Human| serde_json::to_value(store.detail(who, task).await.unwrap()).unwrap();
    let private = detail(&colleague).await;
    assert!(private.get("research_brief").is_none() && private.get("research_gaps").is_none());
    store
        .add_membership(&admin, member, team, "reviewer")
        .await
        .unwrap();
    let visible = detail(&colleague).await;
    assert_eq!(
        visible["research_gaps"],
        json!([{"stage":"evidence","reason":"value_unresolved","field":"code"}])
    );
    assert!(visible["outcome"].is_null() && visible["receipts"] == json!([]));
    store
        .set_collection_grant(&admin, collection, generation, member, None)
        .await
        .unwrap();
    let hidden = detail(&colleague).await;
    assert!(hidden.get("research_brief").is_none() && hidden.get("research_gaps").is_none());
    store
        .correct(
            &admin,
            task,
            Correction {
                scope: FeedbackScope::Task,
                revision: 1,
                note: "Check the receiving record.".into(),
            },
        )
        .await
        .unwrap();
    let queued = detail(&admin).await;
    assert!(queued.get("research_gaps").is_none());
    assert_eq!(
        runtime.step(&store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let held = detail(&admin).await;
    assert_eq!(held["wait"]["kind"], "operator_review");
    assert_eq!(
        held["research_gaps"],
        json!([{"stage":"evidence","reason":"source_access_changed"}])
    );
    assert!(held.get("research_brief").is_none());
    assert!(held["outcome"].is_null() && held["receipts"] == json!([]));
    assert!(detail(&colleague).await.get("research_gaps").is_none());
    let calls: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_calls c
        JOIN model_reservations r ON r.id=c.reservation_id WHERE r.task_id=$1",
    )
    .bind(task)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(calls, 1);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_unavailable_processor_does_not_imply_a_missing_record(pool: sqlx::PgPool) {
    let app = Router::new().route(
        "/model",
        post(|| async {
            (
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"error":"private processor detail"})),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, _, task) = super::guidance::setup(pool.clone(), &endpoint).await;
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(
        runtime.step(&store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let held = serde_json::to_value(store.detail(&admin, task).await.unwrap()).unwrap();
    assert_eq!(held["wait"], json!({"kind":"model_unavailable"}));
    assert_eq!(
        held["research_gaps"],
        json!([{"stage":"processor","reason":"model_unavailable"}])
    );
    assert!(held.get("research_brief").is_none());
    assert!(held["outcome"].is_null() && held["receipts"] == json!([]));
    assert!(!held.to_string().contains("private processor detail"));
    // Pin the real 503 cooldown long enough to be deterministic on a busy runner.
    sqlx::query(
        "UPDATE model_profiles SET unavailable_until=clock_timestamp()+interval '1 hour'
         WHERE unavailable_until IS NOT NULL RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    store.retry_held(&admin, task, 1).await.unwrap();
    assert!(
        store
            .detail(&admin, task)
            .await
            .unwrap()
            .research_gaps
            .is_empty()
    );
    assert_eq!(
        runtime.step(&store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let stopped = serde_json::to_value(store.detail(&admin, task).await.unwrap()).unwrap();
    assert_eq!(stopped["wait"], json!({"kind":"model_not_started"}));
    assert_eq!(
        stopped["research_gaps"],
        json!([{"stage":"processor","reason":"model_not_started"}])
    );
    assert_eq!(stopped["pinned_model"], held["pinned_model"]);
    assert!(stopped.get("research_brief").is_none());
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT count(r.id),count(c.reservation_id) FROM model_reservations r
         LEFT JOIN model_calls c ON c.reservation_id=r.id WHERE r.task_id=$1",
    )
    .bind(task)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (1, 1));
    // Later availability cannot rewrite the origin of an earlier wait.
    sqlx::query("UPDATE model_profiles SET unavailable_until=NULL")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        store.detail(&admin, task).await.unwrap().wait,
        Some(TaskWait::ModelNotStarted)
    );
    store.retry_held(&admin, task, 2).await.unwrap();
    assert_eq!(
        runtime.step(&store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let again = serde_json::to_value(store.detail(&admin, task).await.unwrap()).unwrap();
    assert_eq!(again["wait"], held["wait"]);
    assert_eq!(again["research_gaps"], held["research_gaps"]);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn delayed_journal_cannot_dispatch_after_the_research_window(pool: sqlx::PgPool) {
    use crate::inference::{CallWindow, Meter, MeterFailure};
    use tokio::time::{Duration, Instant};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let (store, _, _, _) = super::guidance::setup(pool.clone(), &endpoint).await;
    let lease = store.claim_live().await.unwrap().unwrap();
    let plan = store.plan_live(&lease).await.unwrap();
    let meter = Meter {
        store: &store,
        profile: plan.model.id,
        origin: CallOrigin::Task(plan.reservation),
    };
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE model_calls IN SHARE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let request = reqwest::Client::new()
        .post(endpoint)
        .timeout(Duration::from_secs(1));
    let window = CallWindow {
        until: Instant::now() + Duration::from_millis(100),
        timeout: Duration::from_secs(1),
    };
    let (outcome, ()) = tokio::join!(
        meter.send_timed::<()>(request, 1024, None, Some(window), |_, _, _| {
            panic!("the model transport must not run after the window closes")
        }),
        async {
            tokio::time::sleep_until(window.until + Duration::from_millis(50)).await;
            blocker.commit().await.unwrap();
        }
    );
    assert!(matches!(outcome, Err(MeterFailure::WindowClosed)));
    assert!(
        tokio::time::timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
    let history: Vec<String> = sqlx::query_scalar("SELECT status FROM model_calls")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(history, ["rejected"]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn slow_research_can_finish_after_the_business_request_limit(pool: sqlx::PgPool) {
    slow_brief(pool, false).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn cancellation_fences_a_slow_research_reply_but_not_its_usage(pool: sqlx::PgPool) {
    slow_brief(pool, true).await;
}

async fn slow_brief(pool: sqlx::PgPool, cancel: bool) {
    use std::{sync::Arc, time::Duration};
    use tokio::sync::Notify;
    let sent = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let app = Router::new().route("/model", post({
        let sent = sent.clone();
        let release = release.clone();
        move || async move {
            sent.notify_one();
            release.notified().await;
            let finding = json!({"kind":"brief","finding":{"decision":"prepare","facts":{"code":"IN-81"},
                "citations":["P1"],"support":{"code":"P1"}}});
            Json(json!({"choices":[{"message":{"content":finding.to_string()}}],
                "usage":{"prompt_tokens":12,"completion_tokens":9}}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, _, task) = super::guidance::setup(pool.clone(), &endpoint).await;
    let runtime = Runtime::new(Duration::from_millis(200))
        .unwrap()
        .with_research_timeout(Duration::from_secs(10))
        .unwrap();
    let (step, ()) = tokio::join!(Box::pin(runtime.step(&store, None)), async {
        tokio::time::timeout(Duration::from_secs(15), sent.notified())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
        if cancel {
            store.cancel(&admin, task, 1).await.unwrap();
        }
        release.notify_one();
    });
    let detail = store.detail(&admin, task).await.unwrap();
    if cancel {
        assert!(matches!(step, Err(Error::Conflict(_))));
        assert_eq!(detail.task.state, "canceled");
        assert!(detail.research_brief.is_none());
    } else {
        assert_eq!(step.unwrap(), Step::Held { task_id: task });
        assert_eq!(detail.research_brief.unwrap().facts["code"], "IN-81");
    }
    assert!(detail.receipts.is_empty() && detail.outcome.is_none());
    let calls: Vec<(String, i64, i64)> =
        sqlx::query_as("SELECT status,input_tokens,output_tokens FROM model_calls")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(calls, vec![("success".to_owned(), 12, 9)]);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn timeout_before_model_headers_keeps_the_charge_unknown(pool: sqlx::PgPool) {
    delayed_model(pool, false).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn timeout_during_a_model_body_preserves_only_the_reported_price(pool: sqlx::PgPool) {
    delayed_model(pool, true).await;
}

async fn delayed_model(pool: sqlx::PgPool, started: bool) {
    use axum::body::Body;
    use openemployee_store::SeatBudget;
    use std::time::Duration;
    let app = Router::new().route("/model", post(move || async move {
        if !started {
            std::future::pending::<()>().await;
        }
        // A complete-looking prefix is not a complete HTTP response.
        let body = Body::from_stream(async_stream::stream! {
            yield Ok::<_, std::io::Error>(r#"{"choices":[{"message":{"content":"{\"kind\":\"hold\"}"}}],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#);
            std::future::pending::<()>().await;
        });
        ([("x-litellm-response-cost", "0.000005")], body)
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, seat, task) = super::guidance::setup(pool.clone(), &endpoint).await;
    sqlx::query("UPDATE model_profiles SET profile=jsonb_set(profile,'{max_call_micros}', '10')")
        .execute(&pool)
        .await
        .unwrap();
    store.company_budget(&admin, 10).await.unwrap();
    store
        .seat_budget(
            &admin,
            seat,
            SeatBudget {
                daily_ceiling: 10,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    // Let admission and settlement use their normal window. Only the
    // simulated provider should time out, not the enclosing leased step.
    let runtime = Runtime::new(Duration::from_secs(10))
        .unwrap()
        .with_research_timeout(Duration::from_millis(650))
        .unwrap();
    assert_eq!(
        runtime.step(&store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let held = serde_json::to_value(store.detail(&admin, task).await.unwrap()).unwrap();
    assert_eq!(
        held["wait"],
        json!({"kind":"model_unavailable","timed_out":true})
    );
    assert_eq!(
        held["research_gaps"],
        json!([{"stage":"processor","reason":"model_unavailable"}])
    );
    assert!(held["pinned_model"].is_string() && held.get("research_brief").is_none());
    assert!(held["outcome"].is_null() && held["receipts"] == json!([]));
    let calls: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_array(status,input_tokens,output_tokens,cost_nanos,cost_source)
           FROM model_calls",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let expected = if started {
        json!(["unavailable", null, null, 5000, "reported"])
    } else {
        json!(["unavailable", null, null, null, null])
    };
    assert_eq!(calls, vec![expected]);
    store.retry_held(&admin, task, 1).await.unwrap();
    let fresh = store.detail(&admin, task).await.unwrap();
    assert!(fresh.wait.is_none() && fresh.research_gaps.is_empty());
    assert_eq!(held["pinned_model"], json!(fresh.pinned_model));
    server.abort();
}
