use super::*;
use crate::execute::Runtime;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_unknown_receiving_time_cannot_discard_the_verified_code_or_imply_delivery(
    pool: sqlx::PgPool,
) {
    let app = Router::new().route("/model",post(|Json(body):Json<Value>| async move {
        let ctx:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        let label=&ctx["knowledge"]["passages"][0]["citation"];
        let finding=json!({"kind":"brief","finding":{
            "decision":"prepare","facts":{"code":"IN-81","time":null},
            "support":{"code":label,"time":null},"citations":[label]
        }});
        Json(json!({"choices":[{"finish_reason":"stop","message":{"content":finding.to_string()}}]}))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, _, task) = super::guidance::setup(pool.clone(), &endpoint).await;
    store
        .revise(
            &admin,
            task,
            1,
            "Delivery",
            json!({"research_brief":{
                "question":"Find the delivery code and receiving time.","fields":["code","time"],
                "purpose":{"kind":"draft"},"field_specs":{
                    "code":{"kind":"record_id","support":"verbatim"},
                    "time":{"kind":"text","support":"verbatim"}
                }
            }}),
        )
        .await
        .unwrap();
    let runtime = Runtime::new(std::time::Duration::from_secs(5)).unwrap();
    assert_eq!(
        runtime.step(&store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let detail = json!(store.detail(&admin, task).await.unwrap());
    let result = &detail["research_brief"];
    assert_eq!(result["review"]["proposed_decision"], "prepare");
    assert_eq!(result["decision"], "escalate");
    assert_eq!(result["facts"], json!({"code":"IN-81","time":null}));
    assert_eq!(result["support"]["code"]["kind"], "verbatim");
    assert!(result["support"].get("time").is_none());
    assert_eq!(
        detail["research_gaps"],
        json!([
            {"stage":"evidence","reason":"value_unresolved","field":"time"}
        ])
    );
    assert!(detail["outcome"].is_null() && detail["shared_result"].is_null());
    assert_eq!(detail["receipts"], json!([]));
    let calls: i64 = sqlx::query_scalar("SELECT count(*) FROM model_calls")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(calls, 1);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn malformed_finding_needs_an_authorized_retry_and_fresh_evidence(pool: sqlx::PgPool) {
    // A plain map would keep the last value and lose the conflict.
    verify_retry(pool, FindingIssue::Format,
        r#"{"kind":"brief","finding":{"decision":"prepare","facts":{"code":"never-forward","\u0063ode":"IN-81"},"citations":["P1"],"support":{"code":"P1"}}}"#).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_reviewer_can_retry_an_unknown_decision_without_forwarding_it(pool: sqlx::PgPool) {
    verify_retry(pool, FindingIssue::Decision,
        r#"{"kind":"brief","finding":{"decision":"never-forward","facts":{"code":"IN-81"},"citations":["P1"],"support":{"code":"P1"}}}"#).await;
}

async fn verify_retry(pool: sqlx::PgPool, issue: FindingIssue, rejected_reply: &'static str) {
    let count = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route("/model", post({
        let count = count.clone();
        move |Json(body): Json<Value>| async move {
            let ctx: Value = serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            let content = match count.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    assert!(ctx["knowledge"].get("retry_issue").is_none());
                    assert!(ctx["knowledge"]["passages"][0]["text"].as_str().unwrap().contains("IN-81"));
                    rejected_reply.to_owned()
                }
                1 => {
                    assert!(!body.to_string().contains("never-forward"));
                    assert_eq!(ctx["knowledge"]["retry_issue"], json!(issue));
                    if issue == FindingIssue::Decision {
                        assert!(body["messages"][0]["content"].as_str().unwrap().contains("finding.decision"));
                    }
                    assert_eq!(ctx["answer_layout"]["finding"]["facts"], json!({"code":"<record_id>"}));
                    let label = &ctx["knowledge"]["passages"].as_array().unwrap().iter()
                        .find(|p| p["text"].as_str().unwrap().contains("IN-93")).unwrap()["citation"];
                    let fixed = json!({"kind":"brief","finding":{"decision":"prepare","facts":{"code":"IN-93"},
                        "citations":[label],"support":{"code":label}}});
                    format!("```json\n{fixed}\n```")
                }
                _ => panic!("a second retry was not authorized"),
            };
            Json(json!({"choices":[{"finish_reason":"stop","message":{"content":content}}],
                  "usage":{"prompt_tokens":10,"completion_tokens":20}}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, seat, task) = super::guidance::setup(pool.clone(), &endpoint).await;
    sqlx::query("UPDATE model_profiles SET profile=jsonb_set(profile,'{max_call_micros}', '10')")
        .execute(&pool)
        .await
        .unwrap();
    store.company_budget(&admin, 20).await.unwrap();
    store
        .seat_budget(
            &admin,
            seat,
            openemployee_store::SeatBudget {
                daily_ceiling: 20,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    let runtime = Runtime::new(std::time::Duration::from_secs(5)).unwrap();
    let first = Box::pin(runtime.step(&store, None)).await.unwrap();
    assert_eq!(first, Step::Held { task_id: task });
    let rejected = store.detail(&admin, task).await.unwrap();
    assert_eq!(rejected.wait, Some(TaskWait::FindingRejected { issue }));
    assert!(!json!(rejected).to_string().contains("never-forward"));
    assert!(rejected.research_brief.is_none() && rejected.receipts.is_empty());
    assert!(store.claim_live().await.unwrap().is_none());
    let outsider = store.add_employee(&admin, "Other team").await.unwrap().id;
    let token = store.employee_session(&admin, outsider).await.unwrap();
    let actor = store.authenticate(&token).await.unwrap();
    assert!(store.retry_held(&actor, task, 1).await.is_err());
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let cid: Uuid =
        sqlx::query_scalar("SELECT id FROM knowledge_collections WHERE label='Deliveries'")
            .fetch_one(&pool)
            .await
            .unwrap();
    store
        .publish_knowledge(
            &admin,
            cid,
            0,
            KnowledgeDocument {
                external_id: "confirmation".into(),
                title: "Final delivery code".into(),
                source_revision: "1".into(),
                authority: openemployee_store::KnowledgeUse::Record,
                url: None,
                effective_from: None,
                effective_until: None,
                records: vec![openemployee_store::KnowledgeRecord {
                    locator: "Dock".into(),
                    text: "Corrected delivery code: IN-93.".into(),
                }],
            },
        )
        .await
        .unwrap();
    store.retry_held(&admin, task, 1).await.unwrap();
    assert!(matches!(
        store.retry_held(&admin, task, 1).await,
        Err(Error::Conflict(_))
    ));
    let next = Box::pin(runtime.step(&store, None)).await.unwrap();
    assert_eq!(next, Step::Held { task_id: task });
    let accepted = store.detail(&admin, task).await.unwrap();
    assert_eq!(accepted.task.revision, 2);
    assert_eq!(accepted.pinned_model, rejected.pinned_model);
    assert_eq!(accepted.research_brief.unwrap().facts["code"], "IN-93");
    assert!(accepted.shared_result.is_none() && accepted.receipts.is_empty());
    let calls: Vec<(String, Option<i64>, Option<String>)> =
        sqlx::query_as("SELECT status,cost_nanos,cost_source FROM model_calls ORDER BY started_at")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        calls,
        vec![
            ("invalid".into(), None, None),
            ("success".into(), None, None)
        ]
    );
    assert_eq!(count.load(Ordering::SeqCst), 2);
    server.abort();
}
