use super::*;

mod paired;

async fn publish(f: &Fixture, id: &str, text: &str) -> Uuid {
    let mut doc = document("v1", text);
    doc.external_id = id.into();
    let object = f
        .store
        .publish_knowledge(&f.admin, f.collection, 0, doc)
        .await
        .unwrap();
    sqlx::query_scalar("SELECT id FROM knowledge_passages WHERE object_id=$1")
        .bind(object.object_id)
        .fetch_one(f.store.postgres())
        .await
        .unwrap()
}

async fn submit(f: &Fixture, ids: &[Uuid], cite_both: bool) -> (Uuid, Value) {
    let rule = json!({"label":"Status","equals":"Received"});
    let task = f.store.submit(&f.admin,f.seat,"Check arrival",json!({
        "knowledge_citations":ids,
        "research_brief":{"question":"Verify arrival against the register.","fields":["receipt"],
            "purpose":{"kind":"reconcile","outcome_field":"receipt","completion":rule},
            "field_specs":{"receipt":{"kind":"record_id","support":"verbatim","source_label":"Ref"}}}
    }),&Uuid::new_v4().to_string()).await.unwrap().id;
    let (lease, mut plan) = f.planned().await;
    let draft = || Finding {
        decision: FindingDecision::Reconciled,
        review: None,
        support_review: None,
        citations: if cite_both {
            ids.to_vec()
        } else {
            vec![ids[0]]
        },
        facts: [("receipt".into(), json!("DEL-80"))].into(),
        support: [(
            "receipt".into(),
            FieldSupport::Verbatim { citation: ids[0] },
        )]
        .into(),
    };
    plan.input["research_brief"]["purpose"]["completion"]["equals"] = json!("Proposed");
    assert!(matches!(
        f.store.submit_finding(&lease, draft(), &plan).await,
        Err(Error::Finding(FindingIssue::Support))
    ));
    plan.input["research_brief"]["purpose"]["completion"] = rule.clone();
    f.store
        .submit_finding(&lease, draft(), &plan)
        .await
        .unwrap();
    let detail = json!(f.store.detail(&f.admin, task).await.unwrap());
    let saved = &detail["research_brief"];
    assert_eq!(saved["review"]["purpose"]["completion"], rule);
    assert_eq!(saved["review"]["proposed_decision"], "reconciled");
    assert_eq!(saved["facts"]["receipt"], "DEL-80");
    assert_eq!(saved["support"]["receipt"]["citation"], json!(ids[0]));
    assert_eq!(saved["citations"], json!(draft().citations));
    assert_eq!(detail["task"]["state"], "waiting");
    assert_eq!(detail["receipts"], json!([]));
    assert!(detail["outcome"].is_null() && detail["shared_result"].is_null());
    assert_eq!(cost(f, task).await, (1, 1, 1000));
    (task, detail)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn the_status_must_be_unique_exact_and_on_the_same_record(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let unrelated = publish(&f, "unrelated", "Ref: DEL-81\nStatus: Received").await;
    for (i, (status, issue)) in [
        ("Approval: Pending", "missing"),
        ("Status: Not Received", "different"),
        ("Status: Received pending approval", "different"),
        ("Proposed status: Received", "missing"),
        ("Status: received", "different"),
        ("Status: Received\nStatus: Pending", "repeated"),
        ("Status: Received\nStatus: Received", "repeated"),
        ("Status:   \t", "blank"),
        ("Status: Received\u{2028}Pending", "malformed"),
    ]
    .iter()
    .enumerate()
    {
        let selected = publish(&f, &format!("log-{i}"), &format!("Ref: DEL-80\n{status}")).await;
        let (_, detail) = submit(&f, &[selected, unrelated], true).await;
        assert_eq!(detail["research_brief"]["decision"], "escalate", "{status}");
        assert_eq!(
            detail["research_gaps"],
            json!([
                {"stage":"disposition","reason":"completion_required","field":"receipt","status_issue":issue}
            ])
        );
    }
    let good = publish(&f, "actual", "Ref: DEL-80\nStatus: Received").await;
    let (_, detail) = submit(&f, &[good], false).await;
    assert_eq!(detail["research_brief"]["decision"], "reconciled");
    assert!(detail.get("research_gaps").is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_status_explanation_requires_the_original_record_on_reopen(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let id = publish(&f, "booking", "Ref: DEL-80\nStatus: Awaiting signature").await;
    let (task, held) = submit(&f, &[id], false).await;
    assert_eq!(held["research_gaps"][0]["status_issue"], "different");
    assert!(
        !held["research_gaps"]
            .to_string()
            .contains("Awaiting signature")
    );
    let source = f.store.resolve_knowledge_hit(&f.admin, id).await.unwrap();
    f.store
        .remove_knowledge(&f.admin, f.collection, source.object_id, source.revision)
        .await
        .unwrap();
    let current = json!(f.store.detail(&f.admin, task).await.unwrap());
    assert!(current.get("research_brief").is_none());
    assert!(!current.to_string().contains("status_issue"));
    assert!(current["receipts"].as_array().unwrap().is_empty());
    assert_eq!(cost(&f, task).await, (1, 1, 1000));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_disputed_status_requires_review_even_after_reopening(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let received = publish(&f, "entry", "Ref: DEL-80\nStatus: Received").await;
    let pending = publish(&f, "pending", "Ref: DEL-80\nStatus: Proposed").await;
    for both in [true, false] {
        let (task, detail) = submit(&f, &[received, pending], both).await;
        let pair = if both {
            json!([1, 2])
        } else {
            json!({"cited":1,"other":pending})
        };
        assert_eq!(detail["research_brief"]["decision"], "escalate");
        assert_eq!(
            detail["research_gaps"],
            json!([
                {"stage":"disposition","reason":"completion_differs","field":"receipt","sources":pair}
            ])
        );
        sqlx::query("UPDATE research_briefs SET finding=jsonb_set(finding,'{decision}','\"reconciled\"') WHERE task_id=$1")
            .bind(task).execute(f.store.postgres()).await.unwrap();
        let reopened = json!(f.store.detail(&f.admin, task).await.unwrap());
        assert_eq!(reopened["research_brief"], detail["research_brief"]);
        assert_eq!(reopened["research_gaps"], detail["research_gaps"]);
        let stored: String =
            sqlx::query_scalar("SELECT finding->>'decision' FROM research_briefs WHERE task_id=$1")
                .bind(task)
                .fetch_one(f.store.postgres())
                .await
                .unwrap();
        assert_eq!(stored, "reconciled");
        assert_eq!(cost(&f, task).await, (1, 1, 1000));
    }
    use openemployee_store::precedence::{Attestation, Passage};
    let current = f
        .store
        .resolve_knowledge_hit(&f.admin, received)
        .await
        .unwrap();
    let old = f
        .store
        .resolve_knowledge_hit(&f.admin, pending)
        .await
        .unwrap();
    f.store
        .attest_precedence(
            &f.admin,
            f.collection,
            Attestation {
                id: Uuid::new_v4(),
                generation: current.generation,
                governing: Passage::from(&current),
                alternative: Passage::from(&old),
            },
        )
        .await
        .unwrap();
    let (task, detail) = submit(&f, &[received, pending], false).await;
    assert_eq!(detail["research_brief"]["decision"], "reconciled");
    assert!(detail.get("research_gaps").is_none());

    // Earlier calls saw the same two records. Their labels cannot stand in
    // for a missing or changed peer in this call's evidence.
    let original: Value =
        sqlx::query_scalar("SELECT passages FROM research_call_evidence WHERE task_id=$1")
            .bind(task)
            .fetch_one(f.store.postgres())
            .await
            .unwrap();
    let peer = original
        .as_array()
        .unwrap()
        .iter()
        .position(|entry| entry["citation_id"] == json!(pending))
        .unwrap();
    let mut missing = original.clone();
    missing.as_array_mut().unwrap().remove(peer);
    let mut changed = original.clone();
    changed[peer]["label"] = json!("P8");
    assert_ne!(original[peer]["label"], changed[peer]["label"]);
    for (manifest, decision) in [
        (missing, "escalate"),
        (changed, "escalate"),
        (original, "reconciled"),
    ] {
        sqlx::query("UPDATE research_call_evidence SET passages=$1 WHERE task_id=$2")
            .bind(manifest)
            .bind(task)
            .execute(f.store.postgres())
            .await
            .unwrap();
        let reopened = json!(f.store.detail(&f.admin, task).await.unwrap());
        assert_eq!(reopened["research_brief"]["decision"], decision);
    }
    assert_eq!(cost(&f, task).await, (1, 1, 1000));
}
