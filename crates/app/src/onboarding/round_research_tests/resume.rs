use super::*;
use std::sync::Mutex;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_teacher_resumes_each_round_with_new_evidence_and_only_unanswered_topics(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let admin_key = store.bootstrap("Ceramics", "Administrator").await.unwrap();
    let admin = store.authenticate(&admin_key).await.unwrap();
    let team = store.add_team(&admin, "Receiving").await.unwrap().id;
    let id = store.add_employee(&admin, "Taylor").await.unwrap().id;
    store
        .add_membership(&admin, id, team, "owner")
        .await
        .unwrap();
    let token = store.employee_session(&admin, id).await.unwrap();
    let teacher = store.authenticate(&token).await.unwrap();
    let collection = store
        .create_collection(&teacher, Uuid::new_v4(), "Goods in")
        .await
        .unwrap();
    document(
        &store,
        &teacher,
        collection,
        "MAT-417",
        "Use count receipts.",
    )
    .await;
    document(
        &store,
        &teacher,
        collection,
        "DEL-203",
        "Require signed dockets.",
    )
    .await;
    document(
        &store,
        &teacher,
        collection,
        "IDEA-901",
        "Unused speculative lookup.",
    )
    .await;
    let mut setup = workbook(team, collection, "demonstration").setup;
    setup.brief.inputs.extend(
        serde_json::from_value::<Vec<openemployee_store::onboarding::TeachingInput>>(
            json!([{"kind":"job_description","text":"Coordinate the morning intake."},
               {"kind":"example","text":"A cracked crate was held."},
               {"kind":"recommendation","text":"Maybe use IDEA-901 for weekends."}]),
        )
        .unwrap(),
    );
    let prompts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen = prompts.clone();
    let (endpoint, provider) = serve(Router::new().route("/", post(move |Json(body): Json<Value>| {
        let seen = seen.clone();
        async move {
            let ctx: Value = serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            let answers: Vec<_> = ctx["next_topics"].as_array().unwrap().iter().map(|topic|{
                let fact = match topic.as_str().unwrap() {
                    "responsibilities" => Some("Use count receipts."),
                    "dependencies" => Some("Require signed dockets."),
                    _ => None,
                };
                if let Some(fact) = fact && let Some(source) = ctx["company_evidence"].as_array().unwrap()
                    .iter().find(|record| record["excerpt"] == fact) {
                    return json!({"topic":topic,"recommendation":fact,"evidence":[source["reference"]],"question":null});
                }
                if topic == "recurrence" {
                    return json!({"topic":topic,"recommendation":"Process at weekends.","evidence":["E4"],"question":null});
                }
                json!({"topic":topic, "question":format!("Which {topic} applies?"),
                       "recommendation":"Confirm with the receiving lead.", "evidence":[]})
            }).collect();
            seen.lock().unwrap().push(ctx);
            Json(json!({"choices":[{"message":{"content":json!({"kind":"recommendations","value":answers}).to_string()}}]}))
        }
    }))).await;
    store.company_budget(&admin, 100).await.unwrap();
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
    let (origin, api) = serve(crate::api::router(
        store.clone(),
        None,
        crate::artifacts::Artifacts(None),
    ))
    .await;
    let created = store
        .start_onboarding(&teacher, Uuid::new_v4(), setup)
        .await
        .unwrap();
    let path = format!("{origin}/api/v1/onboarding/{}", created.id);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut revision = created.revision;
    for (index, outstanding) in [
        vec!["outputs", "recurrence"],
        vec!["relationships", "communication"],
        vec!["exceptions", "escalation", "authority"],
        vec!["budget", "qualification"],
    ]
    .into_iter()
    .enumerate()
    {
        let request = json!({"version":{"revision":revision,"request_id":Uuid::new_v4()},
            "profile":profile,"operation":"recommend"});
        let round = || {
            client
                .post(format!("{path}/round"))
                .bearer_auth(&token)
                .json(&request)
                .send()
        };
        round().await.unwrap().error_for_status().unwrap();
        // Lose the reply, reconnect, then try the original request once.
        let restarted = Store::from_pool(pool.clone()).await.unwrap();
        let saved = restarted
            .onboarding_session(&teacher, created.id)
            .await
            .unwrap();
        assert_eq!(saved.revision, revision + 1);
        assert_eq!(round().await.unwrap().status(), StatusCode::CONFLICT);
        assert_eq!(prompts.lock().unwrap().len(), index + 1);
        let pending: Vec<_> = saved.state.pending.iter().map(|p| json!(p.topic)).collect();
        assert_eq!(json!(pending), json!(outstanding));
        assert!(saved.state.pending.iter().all(|p| p.question.is_some()));
        let answers: Vec<_> = outstanding
            .iter()
            .map(|&topic| {
                let answer = match topic {
                    "outputs" => "Route the report under DEL-203.",
                    "recurrence" => "Weekdays only.",
                    "authority" => "Draft only. Never send.",
                    "budget" => "Keep the existing ceiling.",
                    _ => "Ask the receiving lead.",
                };
                json!({"topic":topic,"answer":answer})
            })
            .collect();
        let submission = json!({"version":{"revision":saved.revision,"request_id":Uuid::new_v4()},"answers":answers});
        let send = || {
            client
                .post(format!("{path}/answers"))
                .bearer_auth(&token)
                .json(&submission)
                .send()
        };
        send().await.unwrap().error_for_status().unwrap();
        assert_eq!(send().await.unwrap().status(), StatusCode::CONFLICT);
        revision += 2;
    }
    let final_copy = store
        .onboarding_session(&teacher, created.id)
        .await
        .unwrap();
    assert_eq!(final_copy.revision, 9);
    assert_eq!(final_copy.state.decisions.len(), 11);
    assert_eq!(final_copy.state.sources.len(), 2);
    assert_eq!(
        final_copy.state.decisions[&Topic::Authority].answer,
        "Draft only. Never send."
    );
    assert!(final_copy.state.next_topics().is_empty());
    assert!(!final_copy.state.decisions[&Topic::Responsibilities].confirmed);
    assert!(final_copy.state.decisions[&Topic::Recurrence].confirmed);
    assert!(store.company_budget(&teacher, 10_000).await.is_err());
    assert!(store.onboarding_session(&admin, created.id).await.is_err());
    store
        .add_membership(&admin, id, team, "member")
        .await
        .unwrap();
    assert!(
        store
            .onboarding_session(&teacher, created.id)
            .await
            .is_err()
    );
    let prompts = prompts.lock().unwrap();
    assert_eq!(prompts[0]["company_evidence"].as_array().unwrap().len(), 1);
    assert_eq!(prompts[1]["company_evidence"].as_array().unwrap().len(), 2);
    assert_eq!(
        prompts[1]["decisions"]["recurrence"]["answer"],
        "Weekdays only."
    );
    assert!(
        !prompts
            .iter()
            .any(|p| p.to_string().contains("Unused speculative lookup"))
    );
    api.abort();
    provider.abort();
}
