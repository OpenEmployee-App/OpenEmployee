use super::*;
use openemployee_store::CollectionGrant;
use std::sync::atomic::AtomicUsize;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_teacher_can_finish_a_cut_off_round_without_another_call(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let owner_key = store.bootstrap("Ceramics", "Administrator").await.unwrap();
    let admin = store.authenticate(&owner_key).await.unwrap();
    let team = store.add_team(&admin, "Receiving").await.unwrap().id;
    let id = store.add_employee(&admin, "Taylor").await.unwrap().id;
    store
        .add_membership(&admin, id, team, "owner")
        .await
        .unwrap();
    let key = store.employee_session(&admin, id).await.unwrap();
    let teacher = store.authenticate(&key).await.unwrap();
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Goods in")
        .await
        .unwrap();
    store
        .set_collection_grant(
            &admin,
            collection,
            1,
            id,
            Some(CollectionGrant {
                principal_id: id,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    document(&store, &admin, collection, "MAT-417", "Use count receipts.").await;
    document(
        &store,
        &admin,
        collection,
        "DEL-203",
        "File signed dockets.",
    )
    .await;
    let created = store
        .start_onboarding(
            &teacher,
            Uuid::new_v4(),
            workbook(team, collection, "sop").setup,
        )
        .await
        .unwrap();
    let (origin, api) = serve(crate::api::router(
        store.clone(),
        None,
        crate::artifacts::Artifacts(None),
    ))
    .await;
    let url = format!("{origin}/api/v1/onboarding/{}", created.id);
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let save = |token: &str, revision: i64, request_id: Uuid, answers: &Value| {
        http.post(format!("{url}/direct-answers"))
            .bearer_auth(token)
            .json(
                &json!({"version":{"revision":revision,"request_id":request_id},"answers":answers}),
            )
            .send()
    };
    let first = json!([
        {"topic":"responsibilities","answer":"Inspect incoming goods."},
        {"topic":"outputs","answer":"Route the report under DEL-203."},
        {"topic":"recurrence","answer":"Every weekday."}
    ]);
    let used = Uuid::new_v4();
    let before: Value = save(&key, 1, used, &first)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before["revision"], 2);
    assert_eq!(before["workbook"]["sources"].as_array().unwrap().len(), 1);
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let (endpoint, model) = serve(Router::new().route("/",post(move |Json(body): Json<Value>| {
        let index = count.fetch_add(1,Ordering::SeqCst);
        async move {
            assert_eq!(body["max_tokens"],if index==0 {2048} else {4096});
            assert_eq!(body["response_format"]["type"],if index==0 {"json_object"} else {"json_schema"});
            let ctx:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            assert_eq!(ctx["company_evidence"].as_array().unwrap().len(),2);
            // A parseable response is still incomplete when the provider says so.
            let rows:Vec<_>=ctx["next_topics"].as_array().unwrap().iter().map(|topic|json!({
                "topic":topic,"question":"Use this?","recommendation":"Unfinished private advice.","evidence":[]
            })).collect();
            let content=json!({"kind":"recommendations","value":rows}).to_string();
            Json(json!({"choices":[{"message":{"content":content},"finish_reason":"length"}]}))
        }
    }))).await;
    store.company_budget(&admin, 10).await.unwrap();
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Local".into(),
                    endpoint,
                    model: "trainer".into(),
                    data: DataRule::AllAuthorized,
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: false,
                    max_call_micros: Some(5),
                    teams: [team].into(),
                    seats: Default::default(),
                },
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    for guided in [false, true] {
        let mut request = json!({"version":{"revision":2,"request_id":Uuid::new_v4()},"profile":profile,"operation":"recommend"});
        if guided {
            request["longer_response"] = json!(true);
            request["retry_guidance"] = json!("interview_schema");
        }
        let error = http
            .post(format!("{url}/round"))
            .bearer_auth(&key)
            .json(&request)
            .send()
            .await
            .unwrap();
        assert_eq!(error.status(), StatusCode::CONFLICT);
        let detail: Value = error.json().await.unwrap();
        assert_eq!(detail["error"]["code"], "interview_truncated");
        assert!(!detail.to_string().contains("Unfinished private advice"));
        let opened: Value = http
            .get(&url)
            .bearer_auth(&key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(opened, before);
    }
    let next = json!([
        {"topic":"dependencies","answer":"Require a signed docket."},
        {"topic":"relationships","answer":"The receiving lead signs."},
        {"topic":"communication","answer":"Use a private note."}
    ]);
    let attempt = |answers: &Value| save(&key, 2, Uuid::new_v4(), answers);
    assert_eq!(
        save(&owner_key, 2, Uuid::new_v4(), &next)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        save(&key, 2, used, &next).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    for invalid in [
        first,
        json!([next[0], next[1]]),
        json!([next[0],next[1],{"topic":"authority","answer":"All tools."}]),
    ] {
        assert_eq!(
            attempt(&invalid).await.unwrap().status(),
            StatusCode::CONFLICT
        );
    }
    for invalid in [
        json!([]),
        json!([next[0], next[1], next[1]]),
        json!([next[0],next[1],{"topic":"communication","answer":"   "}]),
        json!([next[0],next[1],{"topic":"communication","answer":"a".repeat(2401)}]),
        json!([next[0],next[1],{"topic":"communication","answer":"File.","evidence":["input:1"]}]),
    ] {
        assert_eq!(
            attempt(&invalid).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let lease = InterviewRevision {
        revision: 2,
        request_id: Uuid::new_v4(),
    };
    store
        .claim_onboarding_round(&teacher, created.id, lease)
        .await
        .unwrap();
    assert_eq!(attempt(&next).await.unwrap().status(), StatusCode::CONFLICT);
    store
        .abandon_onboarding_round(&teacher, created.id, lease)
        .await
        .unwrap();
    let after: Value = attempt(&next)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["revision"], 3);
    assert_eq!(after["workbook"]["sources"].as_array().unwrap().len(), 2);
    assert_eq!(
        after["workbook"]["decisions"]["outputs"],
        before["workbook"]["decisions"]["outputs"]
    );
    assert_eq!(
        after["workbook"]["decisions"]["dependencies"],
        json!({"answer":"Require a signed docket.","confirmed":true,"evidence":[]})
    );
    assert_eq!(attempt(&next).await.unwrap().status(), StatusCode::CONFLICT);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        store
            .company_spend(&admin)
            .await
            .unwrap()
            .processing_reservations,
        10
    );
    let invalid: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_calls WHERE purpose='onboarding' AND status='invalid'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(invalid, 2);
    store
        .set_collection_grant(&admin, collection, 2, id, None)
        .await
        .unwrap();
    let third = json!([
        {"topic":"exceptions","answer":"Stop if unsigned."},
        {"topic":"escalation","answer":"Ask the lead."},
        {"topic":"authority","answer":"Draft only."}
    ]);
    assert_eq!(
        save(&key, 3, Uuid::new_v4(), &third)
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    api.abort();
    model.abort();
}
