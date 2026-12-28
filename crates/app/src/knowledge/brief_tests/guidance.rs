use super::*;
use openemployee_store::{Correction, FeedbackScope, FieldSupport};

const NOTE: &str = "Report the receiving code, not the booking code.";

pub(super) async fn setup(pool: sqlx::PgPool, endpoint: &str) -> (Store, Human, Uuid, Uuid) {
    let (store, admin, seat) =
        crate::workspace::tests::workspace_fixture(pool, endpoint, &["document.read"]).await;
    let settings = store.research_settings(&admin, seat).await.unwrap();
    let worker = serde_json::from_value(settings["principal_id"].clone()).unwrap();
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Deliveries")
        .await
        .unwrap();
    store
        .set_collection_grant(
            &admin,
            collection,
            1,
            worker,
            Some(CollectionGrant {
                principal_id: worker,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    store
        .publish_knowledge(
            &admin,
            collection,
            0,
            KnowledgeDocument {
                external_id: "delivery".into(),
                title: "Delivery".into(),
                source_revision: "1".into(),
                authority: openemployee_store::KnowledgeUse::Record,
                url: None,
                effective_from: None,
                effective_until: None,
                records: vec![openemployee_store::KnowledgeRecord {
                    locator: "Dock".into(),
                    text: "Booking BK-54. Received under IN-81.".into(),
                }],
            },
        )
        .await
        .unwrap();
    store
        .configure_research(
            &admin,
            seat,
            ResearchSettings {
                revision: 0,
                role_digest: settings["role_digest"].as_str().unwrap().into(),
                policy: Some(ResearchPolicy {
                    duty: settings["duties"][0]["id"].as_str().unwrap().into(),
                    collections: [collection].into(),
                    deep: false,
                    longer_brief_replies: false,
                    brief_reply_tokens: None,
                    direct_brief_replies: false,
                    guided_brief_replies: false,
                }),
            },
        )
        .await
        .unwrap();
    let task = store
        .submit(
            &admin,
            seat,
            "Delivery",
            json!({"research_brief":{
                "question":"Find the delivery code.","fields":["code"],
                "field_specs":{"code":{"kind":"record_id","support":"verbatim"}}
            }}),
            "delivery-1",
        )
        .await
        .unwrap();
    (store, admin, seat, task.id)
}

fn correction(revision: i64) -> Correction {
    Correction {
        revision,
        scope: FeedbackScope::Task,
        note: NOTE.into(),
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn direct_research_requires_the_owner_and_keeps_the_standard_ceiling(pool: sqlx::PgPool) {
    check_reply_limit(pool, "direct_brief_replies", json!(true), 1024).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn guided_replies_require_the_owner_and_keep_the_normal_reasoning_mode(pool: sqlx::PgPool) {
    check_reply_limit(pool, "guided_brief_replies", json!(true), 1024).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_longer_brief_requires_current_owner_settings_not_requester_input(pool: sqlx::PgPool) {
    check_reply_limit(pool, "longer_brief_replies", json!(true), 4096).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn extended_research_budget_is_reviewed_bounded_and_persisted(pool: sqlx::PgPool) {
    check_reply_limit(pool, "brief_reply_tokens", json!(8192), 8192).await;
}

async fn check_reply_limit(pool: sqlx::PgPool, setting: &str, value: Value, tokens: u32) {
    let used = tokens - 302;
    let direct = setting == "direct_brief_replies";
    let guided = setting == "guided_brief_replies";
    let app = Router::new().route("/model", post(move |Json(body): Json<Value>| async move {
        assert_eq!(body["max_tokens"], tokens);
        assert_eq!(body.get("reasoning_effort").and_then(Value::as_str),direct.then_some("none"));
        assert!(!body.to_string().contains("direct_brief_replies"));
        assert!(!body.to_string().contains("guided_brief_replies"));
        let ctx: Value = serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(ctx["knowledge"]["searches_remaining"], 3);
        assert_eq!(ctx["knowledge"]["opens_remaining"], 6);
        assert!(!body.to_string().contains("longer_brief_replies"));
        assert!(!body.to_string().contains("brief_reply_tokens"));
        // Only longer drafts receive a second ordinary request window by default.
        if matches!(tokens, 4096 | 8192) {
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        }
        let answer = if guided {
            let format = &body["response_format"];
            assert_eq!(format["type"],"json_schema");
            assert_eq!(format["json_schema"]["strict"],true);
            assert!(!format.to_string().contains("IN-81"));
            assert!(!format.to_string().contains("\"code\""));
            assert_eq!(ctx["answer_fields"],json!({"F1":"code"}));
            assert_eq!(ctx["answer_layout"]["reply"]["F1"],"<record_id>");
            assert_eq!(ctx["answer_layout"]["reply"]["S1"],"<passage label>");
            json!({"reply":{"kind":"brief","decision":"prepare","F1":"IN-81",
                "citations":["P1"],"S1":"P1"}})
        } else {
            assert_eq!(body["response_format"],json!({"type":"json_object"}));
            assert!(ctx.get("answer_fields").is_none());
            json!({"kind":"brief","finding":{"decision":"prepare","facts":{"code":"IN-81"},
                "citations":["P1"],"support":{"code":"P1"}}})
        };
        Json(json!({"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}],
            "usage":{"prompt_tokens":150,"completion_tokens":used}}))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, seat, id) = setup(pool.clone(), &endpoint).await;
    let original = store.research_settings(&admin, seat).await.unwrap();
    assert!(original["policy"].get("longer_brief_replies").is_none());
    assert!(original["policy"].get("brief_reply_tokens").is_none());
    assert!(original["policy"].get("direct_brief_replies").is_none());
    assert!(original["policy"].get("guided_brief_replies").is_none());
    let edit = |changes: Value| {
        let mut policy = original["policy"].clone();
        policy
            .as_object_mut()
            .unwrap()
            .extend(changes.as_object().unwrap().clone());
        serde_json::from_value(json!({"policy":policy, "revision":original["revision"],
            "role_digest":original["role_digest"]}))
        .unwrap()
    };
    let change = json!({(setting):value});
    for invalid in [
        json!({"brief_reply_tokens": 0}),
        json!({"brief_reply_tokens": 8193}),
        json!({"longer_brief_replies":true,"brief_reply_tokens":8192}),
    ] {
        assert!(matches!(
            store.configure_research(&admin, seat, edit(invalid)).await,
            Err(Error::Invalid(_))
        ));
    }
    assert_eq!(
        original,
        store.research_settings(&admin, seat).await.unwrap()
    );
    assert!(store.submit(&admin, seat, "Invalid override",
        json!({"research_brief":{"question":"Find the code.","fields":["code"],(setting):value}}),
        "no-requester-override").await.is_err());
    let colleague = store.add_employee(&admin, "Dispatcher").await.unwrap().id;
    let token = store.employee_session(&admin, colleague).await.unwrap();
    let reader = store.authenticate(&token).await.unwrap();
    assert!(matches!(
        store
            .configure_research(&reader, seat, edit(change.clone()))
            .await,
        Err(Error::NotFound)
    ));
    store
        .configure_research(&admin, seat, edit(change))
        .await
        .unwrap();
    assert!(matches!(
        store
            .configure_research(&admin, seat, edit(json!({})))
            .await,
        Err(Error::Conflict(_))
    ));
    let reopened = Store::from_pool(pool.clone()).await.unwrap();
    let current = reopened.research_settings(&admin, seat).await.unwrap();
    assert_eq!(current["policy"][setting], value);
    let worker = Runtime::new(std::time::Duration::from_secs(if tokens == 1024 {
        10
    } else {
        1
    }))
    .unwrap();
    assert_eq!(
        worker.step(&reopened, None).await.unwrap(),
        Step::Held { task_id: id }
    );
    let detail = reopened.detail(&admin, id).await.unwrap();
    let draft = detail
        .research_brief
        .expect("the draft should arrive before the evidence check window");
    assert_eq!(draft.facts["code"], "IN-81");
    assert!(detail.receipts.is_empty() && detail.outcome.is_none());
    let calls: Vec<i64> = sqlx::query_scalar("SELECT output_tokens FROM model_calls")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(calls, vec![i64::from(used)]);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_provider_rejecting_guided_replies_is_metered_without_a_silent_retry(pool: sqlx::PgPool) {
    let app = Router::new().route(
        "/model",
        post(|Json(body): Json<Value>| async move {
            assert_eq!(body["response_format"]["type"], "json_schema");
            (
                axum::http::StatusCode::BAD_REQUEST,
                Json(json!({"error":{"message":"unsupported-private-schema"}})),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, seat, task) = setup(pool.clone(), &endpoint).await;
    let mut settings = store.research_settings(&admin, seat).await.unwrap();
    settings["policy"]["guided_brief_replies"] = json!(true);
    // Simulate a metered endpoint with room for a second request. A refusal
    // must not trigger a format fallback or be treated as a free call.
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
    let cfg = serde_json::from_value(json!({"role_digest":settings["role_digest"],
        "revision":settings["revision"],"policy":settings["policy"]}))
    .unwrap();
    store.configure_research(&admin, seat, cfg).await.unwrap();
    let worker = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(
        worker.step(&store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let detail = store.detail(&admin, task).await.unwrap();
    assert_eq!(detail.wait, Some(TaskWait::InvalidReply));
    assert!(
        detail.research_brief.is_none() && detail.receipts.is_empty() && detail.outcome.is_none()
    );
    assert!(
        !json!(detail)
            .to_string()
            .contains("unsupported-private-schema")
    );
    assert!(store.claim_live().await.unwrap().is_none());
    let calls: Vec<(String, Option<i64>, Option<String>, i64)> = sqlx::query_as(
        "SELECT c.status,c.cost_nanos,c.cost_source,r.ceiling_micros
            FROM model_calls c JOIN model_reservations r ON r.id=c.reservation_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(calls, vec![("rejected".to_owned(), None, None, 10)]);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_parseable_but_truncated_reply_stays_private_and_needs_review(pool: sqlx::PgPool) {
    let app = Router::new().route("/model", post(|Json(body): Json<Value>| async move {
        assert_eq!(body["max_tokens"], 1024);
        let answer = json!({"kind":"brief","finding":{"decision":"prepare","facts":{"code":"IN-81"},
            "citations":["P1"],"support":{"code":"P1"}}});
        Json(json!({"choices":[{"finish_reason":"length","message":{"content":answer.to_string()}}],
            "usage":{"prompt_tokens":150,"completion_tokens":1024}}))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, _, task) = setup(pool.clone(), &endpoint).await;
    let worker = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(
        worker.step(&store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let detail = store.detail(&admin, task).await.unwrap();
    assert_eq!(detail.wait, Some(TaskWait::TruncatedReply));
    assert!(
        detail.research_brief.is_none() && detail.receipts.is_empty() && detail.outcome.is_none()
    );
    let calls: Vec<(String, i64)> = sqlx::query_as("SELECT status,output_tokens FROM model_calls")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(calls, vec![("invalid".to_owned(), 1024)]);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reviewer_can_correct_a_private_draft_without_changing_its_evidence(pool: sqlx::PgPool) {
    let app=Router::new().route("/model",post(|Json(body):Json<Value>| async move {
        let plan:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert!(plan.get("allowed_tools").is_none());
        let code=if let Some(notes)=plan.get("review_notes") {
            assert_eq!(notes,&json!([{"scope":"task","note":NOTE}]));
            "IN-81"
        } else { "BK-54" };
        let response=json!({"kind":"brief","finding":{"decision":"prepare","facts":{"code":code},
            "citations":["P1"],"support":{"code":"P1"}}});
        Json(json!({"choices":[{"message":{"content":response.to_string()}}]}))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, seat, task) = setup(pool.clone(), &endpoint).await;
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
    let reviewer = store
        .add_employee(&admin, "Dispatch reviewer")
        .await
        .unwrap()
        .id;
    store
        .add_membership(&admin, reviewer, team, "reviewer")
        .await
        .unwrap();
    let token = store.employee_session(&admin, reviewer).await.unwrap();
    let session = store.authenticate(&token).await.unwrap();
    let access = store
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
    let worker = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(
        worker.step(&store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let before = store
        .detail(&admin, task)
        .await
        .unwrap()
        .research_brief
        .unwrap();
    assert_eq!(before.facts["code"], "BK-54");
    let id = store.correct(&admin, task, correction(1)).await.unwrap();
    assert!(matches!(
        store.correct(&admin, task, correction(1)).await,
        Err(Error::Conflict(_))
    ));
    let after = store.detail(&admin, task).await.unwrap();
    assert_eq!(after.task.state, "queued");
    assert!(after.research_brief.is_none());
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    assert_eq!(
        worker.step(&restarted, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let after = restarted.detail(&admin, task).await.unwrap();
    assert!(after.receipts.is_empty() && after.outcome.is_none() && after.review.is_none());
    let revised = after.research_brief.unwrap();
    assert_eq!(revised.facts["code"], "IN-81");
    assert_eq!(before.citations, revised.citations);
    assert_eq!(
        revised.support["code"],
        FieldSupport::Verbatim {
            citation: before.citations[0]
        }
    );
    restarted.revoke_feedback(&admin, id).await.unwrap();
    restarted
        .retry_held(&admin, task, after.task.revision)
        .await
        .unwrap();
    assert_eq!(
        worker.step(&restarted, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let last = restarted
        .detail(&admin, task)
        .await
        .unwrap()
        .research_brief
        .unwrap();
    assert_eq!(last.facts["code"], "BK-54");
    assert!(
        store
            .detail(&session, task)
            .await
            .unwrap()
            .research_brief
            .is_some()
    );
    store
        .set_collection_grant(&admin, collection, access, reviewer, None)
        .await
        .unwrap();
    assert!(
        store
            .detail(&session, task)
            .await
            .unwrap()
            .research_brief
            .is_none()
    );
    assert!(matches!(
        store.correct(&session, task, correction(3)).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store.retry_held(&session, task, 3).await,
        Err(Error::Denied)
    ));
    assert_eq!(
        store.detail(&admin, task).await.unwrap().task.state,
        "waiting"
    );
    let saved: i64 = sqlx::query_scalar("SELECT count(*) FROM task_feedback WHERE task_id=$1")
        .bind(task)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(saved, 1);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn withdrawn_guidance_fences_dispatch_and_a_late_answer(pool: sqlx::PgPool) {
    let (store, admin, _, task) = setup(pool.clone(), "http://127.0.0.1:1").await;
    let first = store.correct(&admin, task, correction(1)).await.unwrap();
    let stale = store.claim_live().await.unwrap().unwrap();
    let plan = store.plan_live(&stale).await.unwrap();
    assert_eq!(plan.feedback.len(), 1);
    store.revoke_feedback(&admin, first).await.unwrap();
    assert!(matches!(
        store
            .start_model_call(plan.model.id, CallOrigin::Task(plan.reservation))
            .await,
        Err(Error::Denied)
    ));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls WHERE reservation_id=$1")
            .bind(plan.reservation)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    let second = store.correct(&admin, task, correction(2)).await.unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let plan = store.plan_live(&lease).await.unwrap();
    let citation = plan.brief_context().unwrap().1["P1"];
    let call = store
        .start_model_call(plan.model.id, CallOrigin::Task(plan.reservation))
        .await
        .unwrap();
    store.revoke_feedback(&admin, second).await.unwrap();
    store
        .finish_model_call(call, CallStatus::Success, None, None)
        .await
        .unwrap();
    assert!(matches!(
        store
            .investigate(
                &lease,
                Investigation::Search {
                    query: "receiving".into(),
                    collection: None,
                    keep: vec![],
                },
            )
            .await,
        Err(Error::Denied)
    ));
    let finding = Finding {
        decision: FindingDecision::Prepare,
        review: None,
        support_review: None,
        facts: [("code".to_string(), json!("IN-81"))].into(),
        citations: vec![citation],
        support: [("code".to_string(), FieldSupport::Verbatim { citation })].into(),
    };
    assert!(matches!(
        store.submit_finding(&lease, finding, &plan).await,
        Err(Error::Denied)
    ));
    assert!(
        store
            .detail(&admin, task)
            .await
            .unwrap()
            .research_brief
            .is_none()
    );
}
