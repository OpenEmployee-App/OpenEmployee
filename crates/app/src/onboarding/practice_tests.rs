use super::*;

async fn planner(bad: Arc<AtomicBool>) -> (String, tokio::task::JoinHandle<()>) {
    let app=Router::new().route("/",post(move |Json(body):Json<Value>| {
        let bad=bad.clone();
        async move {
            assert!(body.get("tools").is_none());
            let input:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            let response=if let Some(cases)=input["cases"].as_array() {
                assert!(input.get("decisions").is_none() && input.get("workbook").is_none());
                assert!(!body.to_string().contains("Teacher-only"));
                assert!(cases.iter().all(|c|c.as_object().unwrap().len()==2 && c.get("situation").is_some()));
                let mut rows:Vec<_>=cases.iter().map(|item|{
                    json!({"case":item["case"],"duty":"record","escalate":false,
                        "work":{"next_step":"Compare the signed date with the booking.",
                            "result":"Proposed booking: Saturday.","verification":"Read back the signed movement date."}})
                }).collect();
                if bad.swap(false,Ordering::SeqCst) {
                    rows[0].as_object_mut().unwrap().remove("work");
                }
                rows.reverse();
                json!({"kind":"exercise","value":rows})
            } else if input["next_topics"]==json!([]) {
                json!({"kind":"draft","value":{"role":{"schema_version":1,"role":"registrar",
                    "title":"Loan registrar","mission":"Record signed dates.","capabilities":[],
                    "duties":[{"id":"record","description":"Record movement dates.","outcome_checks":["Compare with signature."],
                        "cases":[{"situation":"Signed on Friday.","expected":"Teacher-only: use Friday.","escalate":false},
                            {"situation":"No signature.","expected":"Teacher-only: hold.","escalate":true}]}]},"gaps":[]}})
            } else {
                let rows:Vec<_>=input["next_topics"].as_array().unwrap().iter().map(|topic|
                    json!({"topic":topic,"recommendation":"Check the signed date.","question":"Confirm?","evidence":[]})).collect();
                json!({"kind":"recommendations","value":rows})
            };
            Json(json!({"choices":[{"message":{"content":response.to_string()}}],"usage":{"prompt_tokens":20,"completion_tokens":30}}))
        }
    }));
    serve(app).await
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn practice_hides_the_key_and_requires_current_editor_evidence_for_each_result(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let admin_token = store.bootstrap("Museum", "Administrator").await.unwrap();
    let admin = store.authenticate(&admin_token).await.unwrap();
    let team = store.add_team(&admin, "Loans").await.unwrap().id;
    let teacher = store.add_employee(&admin, "Registrar").await.unwrap().id;
    store
        .add_membership(&admin, teacher, team, "owner")
        .await
        .unwrap();
    let token = store.employee_session(&admin, teacher).await.unwrap();
    store.company_budget(&admin, 100).await.unwrap();
    let bad = Arc::new(AtomicBool::new(false));
    let (endpoint, model) = planner(bad.clone()).await;
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Training".into(),
                    endpoint,
                    model: "practice".into(),
                    data: DataRule::AllAuthorized,
                    teams: [team].into(),
                    seats: Default::default(),
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: false,
                    max_call_micros: Some(5),
                },
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    let (root, server) = serve(crate::api::router(
        store.clone(),
        None,
        crate::artifacts::Artifacts(None),
    ))
    .await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let path = format!("{root}/api/v1/onboarding");
    let mut book:Value=client.post(&path).bearer_auth(&token)
        .header("Idempotency-Key",Uuid::new_v4().to_string()).json(&json!({
            "team_id":team,"brief":{"title":"Loan registrar","inputs":[{"kind":"sop","text":"Dates need signatures."}]}
        })).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let path = format!("{path}/{}", book["id"].as_str().unwrap());
    let version = |book: &Value| json!({"revision":book["revision"],"request_id":Uuid::new_v4()});
    let post = |path_suffix: &str, b: Value| {
        client
            .post(format!("{path}/{path_suffix}"))
            .bearer_auth(&token)
            .json(&b)
            .send()
    };
    let saved = async |reply: reqwest::Response| {
        assert_eq!(reply.headers()["cache-control"], "private, no-store");
        reply
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    for _ in 0..4 {
        book = saved(
            post(
                "round",
                json!({"version":version(&book),"profile":profile,"operation":"recommend"}),
            )
            .await
            .unwrap(),
        )
        .await;
        let answers: Vec<_> = book["workbook"]["pending"]
            .as_array()
            .unwrap()
            .iter()
            .map(|q| json!({"topic":q["topic"],"answer":q["recommendation"]}))
            .collect();
        book = saved(
            post(
                "answers",
                json!({"version":version(&book),"answers":answers}),
            )
            .await
            .unwrap(),
        )
        .await;
    }
    book = saved(
        post(
            "round",
            json!({"version":version(&book),"profile":profile,"operation":"draft",
        "use_interview_handbook":true}),
        )
        .await
        .unwrap(),
    )
    .await;
    let practice = |book: &Value| {
        json!({"version":version(book),"profile":profile,"operation":"practice",
        "reviewed_digest":book["readiness"]["exercise_digest"]})
    };
    let mut stale = practice(&book);
    stale["reviewed_digest"] = json!("another case set");
    assert_eq!(
        post("round", stale).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    book = saved(post("round", practice(&book)).await.unwrap()).await;
    assert_eq!(
        book["readiness"]["practice"]["cases"],
        json!(["needs_review", "wrong_decision"])
    );
    let review = |book: &Value, case: usize| {
        json!({"version":version(book),"reviewed_digest":book["readiness"]["practice"]["review_digest"],
        "case":case,"passed":false,"note":"Teacher-only: this should be Friday."})
    };
    let mut override_failure = review(&book, 1);
    override_failure["passed"] = json!(true);
    assert_eq!(
        post("reviews", override_failure).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let judgment = review(&book, 0);
    assert_eq!(
        client
            .post(format!("{path}/reviews"))
            .bearer_auth(&admin_token)
            .json(&judgment)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    book = saved(post("reviews", judgment.clone()).await.unwrap()).await;
    assert_eq!(book["readiness"]["practice"]["failed"], 2);
    let release = json!({"revision":book["revision"],"role_digest":book["readiness"]["draft_digest"],
        "confirm_portable":true});
    let pack = saved(post("role", release.clone()).await.unwrap()).await;
    assert_eq!(pack, book["workbook"]["draft"]["role"]);
    assert!(!pack.to_string().contains("Teacher-only"));
    assert!(!pack.to_string().contains(&teacher.to_string()));
    assert_eq!(
        client
            .post(format!("{path}/role"))
            .bearer_auth(&admin_token)
            .json(&release)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    for field in ["role_digest", "confirm_portable"] {
        let mut altered = release.clone();
        altered[field] = if field == "role_digest" {
            json!("wrong")
        } else {
            json!(false)
        };
        assert_eq!(
            post("role", altered).await.unwrap().status(),
            StatusCode::CONFLICT
        );
    }
    assert_eq!(
        post("reviews", judgment).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    bad.store(true, Ordering::SeqCst);
    assert_eq!(
        post("round", practice(&book)).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let reopened = saved(client.get(&path).bearer_auth(&token).send().await.unwrap()).await;
    assert_eq!(reopened, book);
    book = saved(
        post(
            "scenarios",
            json!({"version":version(&book),"case":null,"scenario":{
        "situation":"The signed date changed to Saturday.","duty":"record","escalate":false,
        "expected":"Teacher-only: use Saturday."}}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert!(book["workbook"]["exercise"].is_null());
    assert_eq!(
        post("role", release).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        book["readiness"]["practice"]["cases"],
        json!(["not_run", "not_run", "not_run"])
    );
    let counts:(i64,i64,i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM model_calls WHERE purpose='onboarding'),
        (SELECT count(*) FROM role_versions),(SELECT count(*) FROM seats),(SELECT count(*) FROM tasks)")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(counts, (7, 0, 0, 0));
    server.abort();
    model.abort();
}
