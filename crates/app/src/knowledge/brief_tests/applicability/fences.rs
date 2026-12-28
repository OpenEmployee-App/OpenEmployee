use super::*;

pub(super) async fn redact(f: &Fixture) {
    f.store.set_source_rules(&f.admin,f.seat,UpdateSources{
        expected_revision:0,rules:serde_json::from_value(json!([
            {"id":"mask","source":"knowledge.search","literal":"manifest","mode":"redact"},
            {"id":"private","source":"human.feedback","literal":"route-note","mode":"redact"}
        ])).unwrap(),
    }).await.unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_labeled_value_requires_one_complete_unfiltered_record(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    // The 4 KiB boundary has no word overlap. The first passage alone
    // really does contain a whole-looking line ending in the wrong ID.
    let padding = ".".repeat(4096 - "\nApproved: APR".len());
    for (version, source, candidate) in [
        (
            "split",
            format!("Approved: APR-20\nNote: {}", "word ".repeat(520)),
            "APR-20",
        ),
        ("boundary", format!("{padding}\nApproved: APR-20"), "APR"),
        (
            "filtered",
            "Approved: APR-20\nNote: manifest".to_owned(),
            "APR-20",
        ),
    ] {
        if version == "filtered" {
            redact(&f).await;
        }
        let mut record = document(version, &source);
        record.external_id = version.into();
        f.store
            .publish_knowledge(&f.admin, f.collection, 0, record)
            .await
            .unwrap();
        let hit = f
            .store
            .search_knowledge(
                &f.admin,
                KnowledgeQuery {
                    collection_id: Some(f.collection),
                    query: candidate.into(),
                    limit: Some(10),
                },
            )
            .await
            .unwrap()
            .into_iter()
            .find(|hit| hit.external_id == version)
            .unwrap();
        let citation = hit.citation_id;
        let id = f.store.submit(&f.admin, f.seat, "Read approval", json!({
            "knowledge_citations":[citation],
            "research_brief":{"question":"Read the approved ID", "fields":["code"],
                "field_specs":{"code":{"kind":"record_id","support":"verbatim","source_label":"Approved"}}}
        }), version).await.unwrap().id;
        let (lease, plan) = f.planned().await;
        let text = plan.knowledge.as_ref().unwrap()["passages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["citation"] == json!(citation))
            .unwrap()["text"]
            .as_str()
            .unwrap();
        if version == "boundary" {
            assert_eq!(text.len(), 4096);
            assert!(text.ends_with("Approved: APR"));
        } else {
            assert!(text.contains("Approved: APR-20"));
        }
        assert_eq!(text.contains("[redacted]"), version == "filtered");
        let draft = Finding {
            decision: FindingDecision::Prepare,
            review: None,
            support_review: None,
            facts: [("code".into(), json!(candidate))].into(),
            citations: vec![citation],
            support: [("code".into(), FieldSupport::Verbatim { citation })].into(),
        };
        assert!(matches!(
            f.store.submit_finding(&lease, draft, &plan).await,
            Err(Error::Finding(FindingIssue::Support))
        ));
        f.store.hold(&lease, "operator_review").await.unwrap();
        assert!(
            f.store
                .detail(&f.admin, id)
                .await
                .unwrap()
                .research_brief
                .is_none()
        );
        assert_eq!(cost(&f, id).await, (1, 1, 1000));
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn offsets_are_measured_after_redaction_in_both_review_and_receipt(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    redact(&f).await;
    let task = f.submit(QUESTION).await;
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(
        runtime.step(&f.store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let displayed = TEXT.replace("manifest", "[redacted]");
    let expected = displayed.find("42").unwrap();
    assert_ne!(Some(expected), TEXT.find("42"));
    let data = f.reviews.lock().unwrap()[0].clone();
    assert_eq!(data["checks"][0]["offset"], expected);
    assert_eq!(data["sources"][0]["text"], displayed);
    let draft = f
        .store
        .detail(&f.admin, task)
        .await
        .unwrap()
        .research_brief
        .unwrap();
    assert_eq!(
        draft.support["weight"],
        FieldSupport::SourceNumber {
            citation: f.citation,
            raw: "42".into(),
            offset: expected
        }
    );
    let second = f.submit(QUESTION).await;
    f.store
        .correct(
            &f.admin,
            second,
            Correction {
                revision: 1,
                scope: FeedbackScope::Task,
                note: format!("{NOTE} route-note"),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        runtime.step(&f.store, None).await.unwrap(),
        Step::Held { task_id: second }
    );
    let corrected = f.reviews.lock().unwrap()[1].clone();
    assert_eq!(
        corrected["review_notes"],
        json!([{"scope":"task","note":format!("{NOTE} [redacted]")}])
    );
    assert!(!corrected.to_string().contains("route-note"));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_policy_change_blocks_dispatch_and_a_legacy_call_cannot_gain_a_verdict(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool).await;
    let task = f.submit(QUESTION).await;
    let (lease, plan) = f.planned().await;
    let request = check(&plan, 42);
    let id = f
        .store
        .reserve_support_review_call(&lease, &request)
        .await
        .unwrap()
        .reservation_id;
    redact(&f).await;
    assert!(
        f.store
            .start_model_call(plan.model.id, CallOrigin::Task(id))
            .await
            .is_err()
    );
    assert!(
        f.store
            .reserve_support_review_call(&lease, &request)
            .await
            .is_err()
    );
    assert_eq!(cost(&f, task).await, (2, 1, 1000));
    f.store.hold(&lease, "operator_review").await.unwrap();

    let old = f.submit(QUESTION).await;
    let (old_lease, old_plan) = f.planned().await;
    // Rows created before migration 132 have no reconstructible input or
    // source policy pin. They must never mint a new quantity review.
    sqlx::query("UPDATE research_call_evidence SET brief_sha256=NULL,policy_revision=NULL WHERE reservation_id=$1")
        .bind(old_plan.reservation).execute(f.store.postgres()).await.unwrap();
    assert!(
        f.store
            .reserve_support_review_call(&old_lease, &check(&old_plan, 42))
            .await
            .is_err()
    );
    assert_eq!(cost(&f, old).await, (1, 1, 1000));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_pending_or_lost_reply_can_neither_repeat_nor_certify_a_quantity(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let task = f.submit(QUESTION).await;
    let (lease, plan) = f.planned().await;
    let request = check(&plan, 42);
    let id = f
        .store
        .reserve_support_review_call(&lease, &request)
        .await
        .unwrap()
        .reservation_id;
    let origin = CallOrigin::Task(id);
    let dispatched = f
        .store
        .start_model_call(plan.model.id, origin)
        .await
        .unwrap();
    let recovered = Store::from_pool(f.store.postgres().clone()).await.unwrap();
    let recheck = async || {
        let prior = recovered
            .reserve_support_review_call(&lease, &request)
            .await
            .unwrap();
        assert_eq!(prior.reservation_id, id);
        assert!(prior.completed.is_none());
        assert!(
            recovered
                .start_model_call(plan.model.id, origin)
                .await
                .is_err()
        );
        assert!(
            recovered
                .finish_support_review_call(
                    &lease,
                    &request,
                    id,
                    &[ApplicabilityVerdict::Supported]
                )
                .await
                .is_err()
        );
    };
    recheck().await;
    f.store
        .finish_model_call(dispatched, CallStatus::Unavailable, None, Some(1000))
        .await
        .unwrap();
    recheck().await;
    assert_eq!(cost(&f, task).await, (2, 2, 2000));
    let detail = f.store.detail(&f.admin, task).await.unwrap();
    assert!(
        detail.research_brief.is_none() && detail.outcome.is_none() && detail.receipts.is_empty()
    );
}
