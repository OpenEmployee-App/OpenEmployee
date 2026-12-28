use super::*;

pub(super) const QUESTION: &str = "Check the event and workshop counts in the register.";
const WORKSHOP: &str = "Registrations for Workshop A";
const ATTENDANCE: &str = "Attendance at Workshop A";
const REGISTER: &str = "The event had 47 registrations, including 12 for Workshop A. There were 0 sponsors. Attendance was not recorded.";

pub(super) fn draft() -> Value {
    json!({"reply":{"kind":"brief","decision":"prepare",
        "F1":12,"F2":0,"F3":47,
        "citations":["P1"],"S1":"P1","S2":"P1","S3":"P1"}})
}

pub(super) fn review(checks: &[Value]) -> Value {
    let verdicts: Vec<_> = checks
        .iter()
        .rev()
        .map(|check| {
            let status = if check["description"] == ATTENDANCE {
                "insufficient"
            } else {
                "supported"
            };
            json!({"number":check["number"], "status":status})
        })
        .collect();
    json!({"verdicts":verdicts})
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_scoped_refusal_only_withholds_its_dependents_and_zero_is_still_evidence(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool).await;
    let mut settings = f.store.research_settings(&f.admin, f.seat).await.unwrap();
    settings["policy"]["direct_brief_replies"] = json!(true);
    settings["policy"]["guided_brief_replies"] = json!(true);
    f.store.configure_research(&f.admin,f.seat,serde_json::from_value(json!({
        "role_digest":settings["role_digest"],"revision":settings["revision"],"policy":settings["policy"]
    })).unwrap()).await.unwrap();
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    let mut doc = document("1", REGISTER);
    doc.external_id = "register".into();
    doc.title = "Registration register".into();
    let record = f
        .store
        .publish_knowledge(&f.admin, f.collection, 0, doc)
        .await
        .unwrap();
    let citation: Uuid = sqlx::query_scalar("SELECT id FROM knowledge_passages WHERE object_id=$1")
        .bind(record.object_id)
        .fetch_one(f.store.postgres())
        .await
        .unwrap();
    for description in [WORKSHOP, ATTENDANCE] {
        let task = f.store.submit(&f.admin, f.seat, "Verify counts", json!({
            "knowledge_citations":[citation],"research_brief":{
                "question":QUESTION,"fields":["group","sponsors","total"],
                "field_specs":{
                    "group":{"kind":"integer","support":"source_number","description":description},
                    "sponsors":{"kind":"integer","support":"source_number","description":"Sponsors"},
                    "total":{"kind":"integer","support":"source_number","description":"All event registrations"}
                },
                "derived":{
                    "outside":{"operator":"subtract","left":"total","right":"group","places":0},
                    "per_sponsor":{"operator":"divide","left":"total","right":"sponsors","places":2}
                }
            }
        }), &Uuid::new_v4().to_string()).await.unwrap().id;
        assert_eq!(
            runtime.step(&f.store, None).await.unwrap(),
            Step::Held { task_id: task }
        );
        assert_eq!(cost(&f, task).await, (2, 2, 2000));
        let detail = f.store.detail(&f.admin, task).await.unwrap();
        assert!(detail.receipts.is_empty() && detail.shared_result.is_none());
        let result = detail.research_brief.unwrap();
        assert_eq!(result.decision, FindingDecision::Escalate);
        assert_eq!(result.facts["total"], 47);
        assert_eq!(result.facts["sponsors"], 0);
        assert!(
            result.facts["per_sponsor"].is_null() && !result.support.contains_key("per_sponsor")
        );
        let supported = description == WORKSHOP;
        assert_eq!(
            result.facts["group"],
            if supported { json!(12) } else { Value::Null }
        );
        assert_eq!(
            result.facts["outside"],
            if supported { json!("35") } else { Value::Null }
        );
        for field in ["group", "outside"] {
            assert_eq!(result.support.contains_key(field), supported);
        }
        let reviews = f.reviews.lock().unwrap();
        let last = reviews.last().unwrap();
        assert_eq!(last["checks"][0]["description"], description);
        assert_eq!(last["checks"][0]["offset"], REGISTER.find("12").unwrap());
        assert_eq!(last["checks"].as_array().unwrap().len(), 3);
    }
}
