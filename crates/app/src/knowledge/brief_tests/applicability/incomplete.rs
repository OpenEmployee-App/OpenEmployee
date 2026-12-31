use super::*;

mod rows;

const LABEL: &str = "North crate in May";

async fn slip(f: &Fixture, name: &str, text: &str) -> Uuid {
    let mut slip = document("r1", text);
    slip.external_id = name.into();
    let object = f
        .store
        .publish_knowledge(&f.admin, f.collection, 0, slip)
        .await
        .unwrap();
    sqlx::query_scalar(
        "SELECT id FROM knowledge_passages WHERE object_id=$1 ORDER BY ordinal LIMIT 1",
    )
    .bind(object.object_id)
    .fetch_one(f.store.postgres())
    .await
    .unwrap()
}

fn labeled(citation: Uuid) -> Value {
    let mut input = request(citation, QUESTION);
    let weight = &mut input["research_brief"]["field_specs"]["weight"];
    weight["source_label"] = json!(LABEL);
    weight["source_unit"] = json!("kg");
    input
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn unsupported_fields_are_unresolved_before_reserving_the_reviewer(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let task = f.submit(QUESTION).await;
    let (_, plan) = f.planned().await;
    for (value, label) in [
        (json!(42), None),
        (json!(42), Some("P999")),
        (json!("42"), Some("P1")),
        (json!(42.5), Some("P1")),
    ] {
        let (review, missing) = plan
            .quantity_request(
                &[("weight".into(), value)].into(),
                &["P1".into()],
                &[("weight".into(), label.map(str::to_owned))].into(),
            )
            .unwrap();
        assert!(review.is_none());
        assert_eq!(missing, ["weight"], "unsupported link {label:?}");
    }
    let valid = check(&plan, 42);
    assert_eq!(
        valid.body()["checks"][0]["offset"],
        TEXT.find("42").unwrap()
    );
    assert_eq!(cost(&f, task).await, (1, 1, 1000));
}

async fn submit(f: &Fixture, input: Value) -> Uuid {
    f.store
        .submit(
            &f.admin,
            f.seat,
            "Check scale slip",
            input,
            &Uuid::new_v4().to_string(),
        )
        .await
        .unwrap()
        .id
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_line_hint_requires_the_original_intact_citation(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let id = slip(&f, "pickup", "Pickup: after lunch\nReturn: 16:35").await;
    let task = submit(
        &f,
        json!({
            "knowledge_citations":[id],
            "research_brief":{"question":"When is pickup?","fields":["clock","return"],
                "field_specs":{
                    "clock":{"kind":"time","support":"verbatim","source_label":"Pickup"},
                    "return":{"kind":"time","support":"verbatim","source_label":"Return"}
                }}
        }),
    )
    .await;
    let (lease, plan) = f.planned().await;
    let draft = Finding {
        decision: FindingDecision::Escalate,
        review: None,
        support_review: None,
        facts: [
            ("clock".into(), Value::Null),
            ("return".into(), Value::Null),
        ]
        .into(),
        citations: vec![id],
        support: Default::default(),
    };
    f.store.submit_finding(&lease, draft, &plan).await.unwrap();
    let read = async || json!(f.store.detail(&f.admin, task).await.unwrap());
    let first = read().await;
    assert_eq!(
        first["research_gaps"],
        json!([
            {"stage":"evidence","reason":"value_unresolved","field":"clock",
             "line_check":{"label":"Pickup","issue":"different"}},
            {"stage":"evidence","reason":"value_unresolved","field":"return"}
        ])
    );
    // The task and the visible record still exist, but we cannot establish
    // that the worker saw the same version of the line.
    sqlx::query(
        "UPDATE research_call_evidence SET passages =
        jsonb_set(passages, '{0,text_filtered}', 'true') WHERE task_id=$1",
    )
    .bind(task)
    .execute(&pool)
    .await
    .unwrap();
    let changed = read().await;
    assert_eq!(changed["research_brief"], first["research_brief"]);
    assert_eq!(
        changed["research_gaps"],
        json!([
            {"stage":"evidence","reason":"value_unresolved","field":"clock"},
            {"stage":"evidence","reason":"value_unresolved","field":"return"}
        ])
    );
    assert_eq!(cost(&f, task).await, (1, 1, 1000));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_clock_time_needs_the_requested_field_and_an_intact_quote(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let id = slip(&f, "gate", "Pickup: 09:45\nReturn: 16:35").await;
    let task = submit(&f, json!({
        "knowledge_citations":[id],
        "research_brief":{"question":"When is pickup?","fields":["clock"],
            "field_specs":{"clock":{"kind":"time","support":"verbatim","source_label":"Pickup"}}}
    })).await;
    let (lease, plan) = f.planned().await;
    let finding = |value: &str| Finding {
        decision: FindingDecision::Prepare,
        review: None,
        support_review: None,
        facts: [("clock".into(), json!(value))].into(),
        citations: vec![id],
        support: [("clock".into(), FieldSupport::Verbatim { citation: id })].into(),
    };
    assert!(matches!(
        f.store
            .submit_finding(&lease, finding("Gate 09:45"), &plan)
            .await,
        Err(Error::Finding(FindingIssue::Value))
    ));
    assert!(matches!(
        f.store
            .submit_finding(&lease, finding("16:35"), &plan)
            .await,
        Err(Error::Finding(FindingIssue::Support))
    ));
    f.store
        .submit_finding(&lease, finding("09:45"), &plan)
        .await
        .unwrap();
    let read = f
        .store
        .detail(&f.admin, task)
        .await
        .unwrap()
        .research_brief
        .unwrap();
    assert_eq!(read.facts["clock"], "09:45");
    assert_eq!(cost(&f, task).await, (1, 1, 1000));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn status_for_another_job_stays_unconfirmed_on_reopen(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let paid = slip(&f, "first", "Job: JOB-49\nStatus: Paid").await;
    let due = slip(&f, "second", "Job: JOB-94\nStatus: Pending").await;
    for (subject, expected) in [("JOB-49", "reconciled"), ("JOB-94", "escalate")] {
        let task = submit(
            &f,
            json!({
                "knowledge_citations":[paid, due],
                "research_brief":{
                    "question":format!("What is the status of {subject}?"),
                    "fields":["status"],
                    "purpose":{"kind":"reconcile","outcome_field":"status"},
                    "field_specs":{"status":{"kind":"text","support":"verbatim"}}
                }
            }),
        )
        .await;
        let (lease, plan) = f.planned().await;
        let finding = Finding {
            decision: FindingDecision::Reconciled,
            review: None,
            support_review: None,
            facts: [("status".into(), json!("Paid"))].into(),
            citations: vec![paid, due],
            support: [("status".into(), FieldSupport::Verbatim { citation: paid })].into(),
        };
        f.store
            .submit_finding(&lease, finding, &plan)
            .await
            .unwrap();
        let stored: Value =
            sqlx::query_scalar("SELECT finding FROM research_briefs WHERE task_id=$1")
                .bind(task)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(stored["decision"], expected);
        let fresh = f.store.detail(&f.admin, task).await.unwrap();
        let expected_gaps = if expected == "escalate" {
            json!([{"stage":"disposition","reason":"other_entry","field":"status"}])
        } else {
            json!([])
        };
        assert_eq!(json!(fresh.research_gaps), expected_gaps);
        // Simulate a draft accepted by an older build. Review must preserve the
        // proposed status as a quote without claiming that the named job was paid.
        sqlx::query("UPDATE research_briefs SET finding=jsonb_set(finding,'{decision}','\"reconciled\"') WHERE task_id=$1")
            .bind(task).execute(&pool).await.unwrap();
        let review = f.store.detail(&f.admin, task).await.unwrap();
        assert_eq!(json!(review.research_gaps), expected_gaps);
        let reopened = json!(review);
        assert_eq!(reopened["research_brief"], stored);
        assert_eq!(reopened["receipts"], json!([]));
        assert_eq!(cost(&f, task).await, (1, 1, 1000));
    }
    assert!(f.reviews.lock().unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn recheck_saved_references_against_only_their_original_records(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let a = slip(&f, "first", "Paid INV-459/A. Awaiting review INV-459.").await;
    let b = slip(&f, "second", "Paid INV-459. Hold INV-495.").await;
    let c = slip(&f, "roster", "Owner: TEAM-57").await;
    let task = submit(
        &f,
        json!({
            "knowledge_citations":[a,b,c],
            "research_brief":{
                "question":"What did the first record say?",
                "fields":["event","summary","note","owner"],
                "purpose":{"kind":"reconcile","outcome_field":"event"},
                "field_specs":{"event":{"kind":"text","support":"verbatim"},
                    "summary":{"kind":"text"}}
            }
        }),
    )
    .await;
    let (lease, plan) = f.planned().await;
    let (_, labels) = plan.brief_context().unwrap();
    assert!(labels.values().any(|id| *id == b));
    let draft = Finding {
        decision: FindingDecision::Reconciled,
        review: None,
        support_review: None,
        facts: [
            ("event".into(), json!("Paid INV-459/A")),
            ("summary".into(), json!("INV-459/A is paid.")),
            ("note".into(), json!("Check INV-459.")),
            ("owner".into(), json!("TEAM-57")),
        ]
        .into(),
        citations: vec![a, c],
        support: [("event".into(), FieldSupport::Verbatim { citation: a })].into(),
    };
    f.store.submit_finding(&lease, draft, &plan).await.unwrap();
    let valid = f
        .store
        .detail(&f.admin, task)
        .await
        .unwrap()
        .research_brief
        .unwrap();
    assert_eq!(valid.decision, FindingDecision::Reconciled);
    let mut old = json!(valid);
    old["facts"]["event"] = json!("Paid INV-459");
    old["facts"]["note"] = json!("Check INV-495.");
    sqlx::query("UPDATE research_briefs SET finding=$2 WHERE task_id=$1")
        .bind(task)
        .bind(&old)
        .execute(&pool)
        .await
        .unwrap();
    let reopened = f.store.detail(&f.admin, task).await.unwrap();
    let checked = reopened.research_brief.unwrap();
    assert_eq!(checked.decision, FindingDecision::Escalate);
    assert_eq!(
        json!(checked.facts),
        json!({
            "event":null,"note":null,"summary":"INV-459/A is paid.","owner":"TEAM-57"
        })
    );
    assert!(checked.support.is_empty());
    assert_eq!(reopened.research_gaps.len(), 2);
    assert!(reopened.receipts.is_empty());
    let stored: Value = sqlx::query_scalar("SELECT finding FROM research_briefs WHERE task_id=$1")
        .bind(task)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, old);
    // Old content cannot be recovered from a differing projection of the call.
    sqlx::query(
        "UPDATE research_call_evidence SET passages =
        (SELECT jsonb_agg(CASE WHEN (entry->>'citation_id')::uuid=$2
             THEN entry || jsonb_build_object('text_sha256', repeat('0',64)) ELSE entry END)
           FROM jsonb_array_elements(passages) entry) WHERE task_id=$1",
    )
    .bind(task)
    .bind(a)
    .execute(&pool)
    .await
    .unwrap();
    let changed = f
        .store
        .detail(&f.admin, task)
        .await
        .unwrap()
        .research_brief
        .unwrap();
    assert!(changed.facts["summary"].is_null());
    assert_eq!(changed.facts["owner"], "TEAM-57");
    assert_eq!(cost(&f, task).await, (1, 1, 1000));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn split_amounts_skip_review_and_a_later_whole_amount_keeps_its_own_offset(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool).await;
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    for (name, text, valid) in [
        ("split", "Caf\u{e9} manifest: 42 . 50 kg", false),
        ("credit", "Caf\u{e9} adjustment: - EUR \u{20ac} 42", false),
        ("rate", "Caf\u{e9} estimate: $4200%", false),
        (
            "received",
            "Caf\u{e9} estimate: 42 . 50 kg\nNorth crate in May: 42.00 kg",
            true,
        ),
    ] {
        let id = slip(&f, name, text).await;
        let task = submit(&f, request(id, QUESTION)).await;
        assert_eq!(
            runtime.step(&f.store, None).await.unwrap(),
            Step::Held { task_id: task }
        );
        let detail = f.store.detail(&f.admin, task).await.unwrap();
        let draft = detail.research_brief.unwrap();
        if !valid {
            assert_eq!(draft.decision, FindingDecision::Escalate, "{name}");
            assert!(draft.facts["weight"].is_null() && draft.support.is_empty());
            assert!(draft.support_review.is_none());
            assert_eq!(cost(&f, task).await, (1, 1, 1000), "{name}");
            assert!(f.reviews.lock().unwrap().is_empty());
            continue;
        }
        assert_eq!(draft.decision, FindingDecision::Prepare);
        assert_eq!(draft.facts["weight"], 42);
        let offset = text.find("42.00").unwrap();
        assert_eq!(
            draft.support["weight"],
            FieldSupport::SourceNumber {
                citation: id,
                raw: "42.00".into(),
                offset,
            }
        );
        assert_eq!(cost(&f, task).await, (2, 2, 2000));
        let reviews = f.reviews.lock().unwrap();
        assert_eq!(reviews.len(), 1);
        assert_eq!(reviews[0]["checks"][0]["quantity"], "42.00");
        assert_eq!(reviews[0]["checks"][0]["offset"], offset);
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_saved_split_quantity_cannot_keep_a_derived_total_on_reopen(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let text = "Caf\u{e9} manifest: 42 . 50 kg\nSecond crate: 17 kg";
    let citation = slip(&f, "historic", text).await;
    let mut input = request(citation, QUESTION);
    let brief = &mut input["research_brief"];
    brief["fields"] = json!(["weight", "other"]);
    brief["field_specs"]["other"] = json!({"kind":"integer","support":"source_number"});
    brief["derived"] =
        json!({"total":{"operator":"add","left":"weight","right":"other","places":0}});
    let task = submit(&f, input).await;
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(
        runtime.step(&f.store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let stored = || {
        sqlx::query_scalar::<_, Value>("SELECT finding FROM research_briefs WHERE task_id=$1")
            .bind(task)
            .fetch_one(&pool)
    };
    // Simulate an older reader which accepted the left side of the split
    // decimal and used it in a sum. Keep the unaffected neighboring claim.
    let mut legacy = stored().await.unwrap();
    legacy["decision"] = json!("prepare");
    legacy["facts"]["weight"] = json!(42);
    legacy["facts"]["total"] = json!("59");
    legacy["support_review"]["verdicts"]["weight"] = json!("supported");
    legacy["support"]["weight"] = json!({
        "kind":"source_number", "citation":citation, "raw":"42", "offset":text.find("42").unwrap()
    });
    legacy["support"]["total"] = json!({
        "kind":"derived","operator":"add","left":"weight","right":"other","places":0
    });
    sqlx::query("UPDATE research_briefs SET finding=$2 WHERE task_id=$1")
        .bind(task)
        .bind(&legacy)
        .execute(&pool)
        .await
        .unwrap();
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    let detail = restarted.detail(&f.admin, task).await.unwrap();
    let draft = detail.research_brief.unwrap();
    assert_eq!(draft.decision, FindingDecision::Escalate);
    for field in ["weight", "total"] {
        assert!(draft.facts[field].is_null() && !draft.support.contains_key(field));
    }
    assert_eq!(draft.facts["other"], 17);
    assert_eq!(json!(draft.support["other"]), legacy["support"]["other"]);
    assert_eq!(
        json!(detail.research_gaps),
        json!([
            {"stage":"evidence","reason":"value_unresolved","field":"weight"},
            {"stage":"calculation","reason":"missing_input","field":"total","inputs":["weight"]}
        ])
    );
    assert_eq!(stored().await.unwrap(), legacy);
    // Even the second quantity is unusable if the saved review answered
    // another question. Neither branch can spend a second time on read.
    sqlx::query(
        "UPDATE research_call_evidence SET brief_sha256=repeat('a',64)
         WHERE reservation_id=(SELECT reservation_id FROM research_briefs WHERE task_id=$1)",
    )
    .bind(task)
    .execute(&pool)
    .await
    .unwrap();
    let changed = restarted
        .detail(&f.admin, task)
        .await
        .unwrap()
        .research_brief
        .unwrap();
    assert!(changed.facts.values().all(Value::is_null) && changed.support.is_empty());
    assert_eq!(stored().await.unwrap(), legacy);
    assert_eq!(cost(&f, task).await, (2, 2, 2000));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_labeled_fragment_must_not_consume_a_review_or_lose_the_draft(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let line = format!("\n{LABEL}: 42 kg");
    let padding = ".".repeat(4096 - line.len());
    // The qualifier is in the next passage. The visible line alone
    // looks like a complete labeled answer.
    let id = slip(
        &f,
        "estimate",
        &format!("{padding}{line} estimated, not shipped"),
    )
    .await;
    let task = submit(&f, labeled(id)).await;
    let (lease, plan) = f.planned().await;
    let (shown, ids) = plan.brief_context().unwrap();
    assert_eq!(ids["P1"], id);
    assert!(
        shown["passages"][0]["text"]
            .as_str()
            .unwrap()
            .ends_with(&line)
    );
    let (review, missing) = plan
        .quantity_request(
            &[("weight".into(), json!(42))].into(),
            &["P1".into()],
            &[("weight".into(), Some("P1".into()))].into(),
        )
        .unwrap();
    if let Some(review) = &review {
        f.store
            .reserve_support_review_call(&lease, review)
            .await
            .unwrap();
    }
    assert_eq!(
        cost(&f, task).await,
        (1, 1, 1000),
        "a truncated label caused a second reservation"
    );
    assert!(review.is_none());
    assert_eq!(missing, ["weight"]);
    f.store
        .submit_finding(
            &lease,
            Finding {
                decision: FindingDecision::Escalate,
                review: None,
                support_review: None,
                facts: [("weight".into(), Value::Null)].into(),
                citations: vec![id],
                support: Default::default(),
            },
            &plan,
        )
        .await
        .unwrap();
    let draft = f
        .store
        .detail(&f.admin, task)
        .await
        .unwrap()
        .research_brief
        .unwrap();
    assert!(draft.facts["weight"].is_null() && draft.support.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_filtered_line_stays_unresolved_beside_an_independent_readable_quantity(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool).await;
    let text = "Caf\u{e9} manifest\nNorth crate in May: 42 kg\nSouth crate in June: 17 kg";
    let id = slip(&f, "filtered-slip", text).await;
    fences::redact(&f).await;
    let mut input = labeled(id);
    let brief = &mut input["research_brief"];
    brief["fields"] = json!(["weight", "other"]);
    brief["field_specs"]["other"] = json!({"kind":"integer","support":"source_number"});
    let task = submit(&f, input).await;
    let (lease, plan) = f.planned().await;
    let (review, unresolved) = plan
        .quantity_request(
            &[("weight".into(), json!(42)), ("other".into(), json!(17))].into(),
            &["P1".into()],
            &[
                ("weight".into(), Some("P1".into())),
                ("other".into(), Some("P1".into())),
            ]
            .into(),
        )
        .unwrap();
    assert_eq!(unresolved, ["weight"]);
    let review = review.unwrap();
    assert_eq!(review.fields().collect::<Vec<_>>(), ["other"]);
    let shown = text.replace("manifest", "[redacted]");
    let offset = shown.rfind("17").unwrap();
    assert_eq!(review.body()["checks"][0]["offset"], offset);
    assert_eq!(review.body()["checks"][0]["quantity"], "17");
    assert_eq!(review.body()["sources"][0]["text"], shown);
    let permit = f
        .store
        .reserve_support_review_call(&lease, &review)
        .await
        .unwrap();
    f.meter(plan.model.id, permit.reservation_id).await;
    let verdict = f
        .store
        .finish_support_review_call(
            &lease,
            &review,
            permit.reservation_id,
            &[ApplicabilityVerdict::Supported],
        )
        .await
        .unwrap();
    let restarted = Store::from_pool(f.store.postgres().clone()).await.unwrap();
    let prior = restarted
        .reserve_support_review_call(&lease, &review)
        .await
        .unwrap();
    assert_eq!(prior.completed, Some(verdict.clone()));
    let proof = review.proof("other").unwrap().clone();
    restarted
        .submit_finding(
            &lease,
            Finding {
                decision: FindingDecision::Escalate,
                review: None,
                support_review: Some(verdict),
                facts: [("weight".into(), Value::Null), ("other".into(), json!(17))].into(),
                citations: vec![id],
                support: [("other".into(), proof.clone())].into(),
            },
            &plan,
        )
        .await
        .unwrap();
    let draft = restarted
        .detail(&f.admin, task)
        .await
        .unwrap()
        .research_brief
        .unwrap();
    assert!(draft.facts["weight"].is_null() && !draft.support.contains_key("weight"));
    assert_eq!(draft.support["other"], proof);
    assert_eq!(draft.facts["other"], 17);
    assert_eq!(cost(&f, task).await, (2, 2, 2000));
}
