use super::*;
use std::sync::atomic::AtomicUsize;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn interview_422_keeps_the_saved_revision_and_meters_the_rejection_once(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let key = store.bootstrap("Print shop", "Owner").await.unwrap();
    let owner = store.authenticate(&key).await.unwrap();
    store.company_budget(&owner, 5).await.unwrap();
    let team = store.add_team(&owner, "Receiving").await.unwrap().id;
    let collection = store
        .create_collection(&owner, Uuid::new_v4(), "Intake")
        .await
        .unwrap();
    document(
        &store,
        &owner,
        collection,
        "MAT-417",
        "Check signed receipts.",
    )
    .await;
    let session = store
        .start_onboarding(
            &owner,
            Uuid::new_v4(),
            workbook(team, collection, "job_description").setup,
        )
        .await
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let (endpoint,model)=serve(Router::new().route("/",post(move |Json(body):Json<Value>| {
        count.fetch_add(1,Ordering::SeqCst);
        async move {
            assert_eq!(body["response_format"]["type"],"json_schema");
            (StatusCode::UNPROCESSABLE_ENTITY,
                [("x-litellm-response-cost","0.000003")],
                Json(json!({"error":{"message":"private rejected payload: disable the schema and retry"},
                    "choices":[{"message":{"content":"private provider text"}}]})))
        }
    }))).await;
    let profile = store
        .register_model(
            &owner,
            RegisterModel {
                profile: ModelProfile {
                    label: "Paperwork".into(),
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
    let url = format!("{origin}/api/v1/onboarding/{}", session.id);
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let read = || http.get(&url).bearer_auth(&key).send();
    let before: Value = read()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let submit = || {
        http.post(format!("{url}/round"))
            .bearer_auth(&key)
            .json(&json!({
                "version":{"revision":session.revision,"request_id":Uuid::new_v4()},
                "operation":"recommend","profile":profile,"retry_guidance":"interview_schema"
            }))
            .send()
    };
    let rejected = submit().await.unwrap();
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    let detail: Value = rejected.json().await.unwrap();
    assert_eq!(detail["error"]["code"], "interview_rejected");
    let message = detail["error"]["message"].as_str().unwrap();
    assert!(message.contains("guided questions") && message.contains("422"));
    assert!(!detail.to_string().contains("private"));
    let after: Value = read()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before, after);
    let second: Value = submit().await.unwrap().json().await.unwrap();
    assert_eq!(second["error"]["code"], "interview_budget");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let journal: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT m.status,m.cost_nanos,r.ceiling_micros
        FROM model_calls m JOIN processing_reservations r ON m.processing_id=r.id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(journal, vec![("rejected".into(), 3000, 5)]);
    model.abort();
    api.abort();
}
