use super::*;

const RETURN: &str =
    "Loan: KIT-41\nPeriod: April\nStatus: Returned\nCheck-in: 2027-04-08\nDepot: North";

async fn check(f: &Fixture, ids: &[Uuid], cite_both: bool, known_date: bool) -> (Uuid, Value) {
    let input = json!({"knowledge_citations":ids,"research_brief":{
        "question":"Reconcile the tool return and check-in date at this depot.",
        "fields":["loan","arrival","depot"],
        "purpose":{"kind":"reconcile","outcome_field":"loan",
            "completion":{"label":"Status","equals":"Returned"}},
        "field_specs":{
            "loan":{"kind":"record_id","support":"verbatim","source_label":"Loan"},
            "arrival":{"kind":"date","support":"verbatim","source_label":"Check-in"},
            "depot":{"kind":"text","support":"verbatim","source_label":"Depot"}
        }
    }});
    let task = f
        .store
        .submit(
            &f.admin,
            f.seat,
            "Reconcile tool return",
            input,
            &Uuid::new_v4().to_string(),
        )
        .await
        .unwrap()
        .id;
    let (lease, plan) = f.planned().await;
    let citations = if cite_both {
        ids.to_vec()
    } else {
        vec![ids[0]]
    };
    let mut draft: Finding = serde_json::from_value(json!({
        "decision":"reconciled","citations":citations,
        "facts":{"loan":"KIT-41","arrival":"2027-04-08","depot":"North"},
        "support":{
            "loan":{"kind":"verbatim","citation":ids[0]},
            "arrival":{"kind":"verbatim","citation":ids[0]},
            "depot":{"kind":"verbatim","citation":ids[0]}
        }
    }))
    .unwrap();
    if !known_date {
        draft.facts.insert("arrival".into(), Value::Null);
        draft.support.remove("arrival");
        let mut unknown = json!(draft);
        unknown["facts"] = json!({"arrival":null,"loan":null,"depot":null});
        unknown["support"] = json!({});
        assert!(matches!(
            f.store
                .submit_finding(&lease, serde_json::from_value(unknown).unwrap(), &plan)
                .await,
            Err(Error::Finding(FindingIssue::Unresolved))
        ));
        let mut wrong = json!(draft);
        wrong["facts"]["depot"] = json!("Other depot");
        assert!(matches!(
            f.store
                .submit_finding(&lease, serde_json::from_value(wrong).unwrap(), &plan)
                .await,
            Err(Error::Finding(FindingIssue::Support))
        ));
    }
    f.store.submit_finding(&lease, draft, &plan).await.unwrap();
    let view = json!(f.store.detail(&f.admin, task).await.unwrap());
    let saved = &view["research_brief"];
    assert_eq!(saved["review"]["proposed_decision"], "reconciled");
    assert_eq!(saved["citations"], json!(citations));
    assert_eq!(saved["facts"]["loan"], "KIT-41");
    assert_eq!(saved["facts"]["depot"], "North");
    assert_eq!(view["task"]["state"], "waiting");
    assert!(view["outcome"].is_null() && view["shared_result"].is_null());
    assert_eq!(view["receipts"], json!([]));
    assert_eq!(cost(f, task).await, (1, 1, 1000));
    (task, view)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_second_changed_line_cannot_hide_a_disputed_return(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let selected = publish(&f, "return", RETURN).await;
    let disputed = RETURN
        .replace("Returned", "Pending")
        .replace("04-08", "04-10");
    // A status from a different loan or accounting period has no bearing.
    for (key, other) in [
        ("different-loan", disputed.replace("KIT-41", "KIT-43")),
        ("different-period", disputed.replace("April", "March")),
        ("different-depot", disputed.replace("North", "South")),
    ] {
        let peer = publish(&f, key, &other).await;
        let (_, detail) = check(&f, &[selected, peer], true, true).await;
        assert_eq!(detail["research_brief"]["decision"], "reconciled");
        assert!(detail.get("research_gaps").is_none());
    }
    let peer = publish(&f, "correction", &disputed).await;
    for both in [true, false] {
        let (task, detail) = check(&f, &[selected, peer], both, true).await;
        let answer = &detail["research_brief"];
        assert_eq!(answer["decision"], "escalate");
        assert!(answer["facts"]["arrival"].is_null());
        assert!(answer["support"].get("arrival").is_none());
        let (reason, pair) = if both {
            ("values_differ", json!([1, 2]))
        } else {
            ("other_record_differs", json!({"cited":1,"other":peer}))
        };
        assert_eq!(
            detail["research_gaps"],
            json!([
                {"stage":"evidence","reason":reason,"field":"arrival","sources":pair},
                {"stage":"disposition","reason":"completion_differs","field":"loan","sources":pair}
            ])
        );
        let persisted: Value =
            sqlx::query_scalar("SELECT finding FROM research_briefs WHERE task_id=$1")
                .bind(task)
                .fetch_one(f.store.postgres())
                .await
                .unwrap();
        assert_eq!(persisted["decision"], "escalate");
        assert!(persisted["facts"]["arrival"].is_null());
        // Old revisions selected the favorable entry. Reopening one must
        // surface both disputes without rewriting the original finding.
        let mut earlier = persisted;
        earlier["decision"] = json!("reconciled");
        earlier["facts"]["arrival"] = json!("2027-04-08");
        earlier["support"]["arrival"] = json!({"kind":"verbatim","citation":selected});
        sqlx::query("UPDATE research_briefs SET finding=$1 WHERE task_id=$2")
            .bind(&earlier)
            .bind(task)
            .execute(f.store.postgres())
            .await
            .unwrap();
        let reopened = json!(f.store.detail(&f.admin, task).await.unwrap());
        assert_eq!(reopened["research_brief"], detail["research_brief"]);
        assert_eq!(reopened["research_gaps"], detail["research_gaps"]);
        let unchanged: Value =
            sqlx::query_scalar("SELECT finding FROM research_briefs WHERE task_id=$1")
                .bind(task)
                .fetch_one(f.store.postgres())
                .await
                .unwrap();
        assert_eq!(unchanged, earlier);
        assert_eq!(cost(&f, task).await, (1, 1, 1000));
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_explicit_unknown_preserves_the_supported_remainder_for_review(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let receipt = publish(
        &f,
        "partial-return",
        &RETURN.replace("Check-in: 2027-04-08\n", ""),
    )
    .await;
    let (_, detail) = check(&f, &[receipt], false, false).await;
    assert_eq!(detail["research_brief"]["decision"], "escalate");
    assert_eq!(
        detail["research_gaps"],
        json!([
            {"stage":"evidence","reason":"value_unresolved","field":"arrival",
             "line_check":{"label":"Check-in","issue":"missing"}}
        ])
    );
}
