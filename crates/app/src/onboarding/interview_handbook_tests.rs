use super::*;
use std::sync::atomic::AtomicUsize;

fn short_reply() -> Value {
    json!({"kind":"draft","value":{
        "role":{"schema_version":1,"role":"label-steward","title":"Parcel label steward",
            "mission":"Review damaged labels.","capabilities":[],
            "duties":[{"id":"sort","description":"Decide whether a label is legible.",
                "outcome_checks":["Record the disposition in a private report."],"cases":[
                    {"situation":"Barcode and text match.","expected":"Record a clear match.","escalate":false},
                    {"situation":"Address missing.","expected":"Ask the dispatch lead.","escalate":true}
                ]}]},
        "gaps":["Who covers weekends?"]
    }})
}

async fn model(
    store: Store,
    admin: Human,
    collection: Uuid,
    document: Uuid,
) -> (String, tokio::task::JoinHandle<()>) {
    let drafts = Arc::new(AtomicUsize::new(0));
    let router=Router::new().route("/",post(move |Json(body):Json<Value>| {
        let (store,admin,drafts)=(store.clone(),admin.clone(),drafts.clone());
        async move {
            assert!(body.get("tools").is_none());
            let instructions = body["messages"][0]["content"].as_str().unwrap();
            let context:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            let topics=context["next_topics"].as_array().unwrap();
            let response = if topics.is_empty() {
                let template:Value=serde_json::from_str(instructions.lines().find(|l|l.starts_with('{')).unwrap()).unwrap();
                let index=drafts.fetch_add(1,Ordering::SeqCst);
                if matches!(index,10 | 11) {
                    assert_eq!(body["reasoning_effort"],"none");
                } else {
                    assert!(body.get("reasoning_effort").is_none());
                }
                if index >= 5 {
                    assert_eq!(body["max_tokens"],match index {10=>2048, 11=>4096, _=>8192});
                    assert!(body.get("response_format").is_none());
                    assert!(template.get("duties").is_some());
                    let mut outline=json!({"role":"label-steward","title":"Parcel label steward",
                        "mission":"Review damaged labels.","gaps":[],
                        "duties":[{"work":"Read labels.","check":"Compare with dispatch records.",
                            "routine":"Legible address.","result":"Record the matching route.",
                            "exception":"Address missing.","ask":"Ask the dispatch lead."}]});
                    match index {
                        5 => outline["capabilities"]=json!(["mail.send"]),
                        6 => outline["duties"][0]["escalate"]=json!(false),
                        7 => outline["duties"][0]["check"]=json!("E1"),
                        8..=11 => (),
                        12 => store.remove_knowledge(&admin,collection,document,1).await.unwrap(),
                        _ => panic!("unexpected retry")
                    }
                    return Json(json!({"choices":[{"finish_reason":if matches!(index,8|10) {"length"}else{"stop"},
                        "message":{"content":outline.to_string()}}],"usage":{"prompt_tokens":100,"completion_tokens":50}}));
                }
                assert_eq!(body["max_tokens"], if index < 2 {8192} else {16384});
                assert_eq!(template["value"].get("handbook").is_some(),index==0);
                let format=&body["response_format"];
                if index < 2 {
                    assert!(body.get("response_format").is_none());
                } else {
                    assert_eq!(format["json_schema"]["name"], "interview_short_draft");
                    assert_eq!(format["json_schema"]["strict"], true);
                    assert!(!format.to_string().contains("parcel"));
                }
                let mut draft=short_reply();
                match index {
                    0 | 1 => (),
                    2 => draft["value"]["handbook"]=json!([{"topic":"authority","guidance":"Authorize dispatch","evidence":["E1"]}]),
                    3 => draft["value"]["role"]["capabilities"]=json!(["mail.send"]),
                    4 => draft["value"]["gaps"]=json!(["Which hub handles reroutes?"]),
                    _ => panic!("unexpected retry"),
                }
                draft
            } else {
                assert_eq!(body["max_tokens"], 4096);
                assert!(body.get("response_format").is_none());
                let reference=&context["company_evidence"][0]["reference"];
                assert_eq!(reference,"E2");
                if topics.iter().any(|topic| topic == "dependencies") {
                    assert_eq!(body["reasoning_effort"], "none");
                    assert!(instructions.contains("The teacher will confirm each suggestion."));
                    let answers: serde_json::Map<String, Value> = topics.iter().map(|topic| (
                        topic.as_str().unwrap().to_owned(),
                        json!({"answer": format!("Review parcel instructions for {topic}."), "evidence":[reference]})
                    )).collect();
                    return Json(json!({"choices":[{"message":{"content":Value::Object(answers).to_string()}}],
                        "usage":{"prompt_tokens":100,"completion_tokens":50}}));
                }
                assert!(body.get("reasoning_effort").is_none());
                let rows:Vec<_>=topics.iter().map(|topic|json!({
                    "topic":topic,"recommendation":format!("Review parcel instructions for {topic}."),
                    "question":if topic=="outputs"{Value::Null}else{json!("Is this correct?")},
                    "evidence":[reference]
                })).collect();
                json!({"kind":"recommendations","value":rows})
            };
            let text=response.to_string();
            Json(json!({"choices":[{"message":{"content":text}}],"usage":{"prompt_tokens":100,"completion_tokens":50}}))
        }
    }));
    serve(router).await
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn shorter_drafts_keep_editor_answers_sources_and_open_questions(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let bootstrap = store.bootstrap("Parcels", "Administrator").await.unwrap();
    let admin = store.authenticate(&bootstrap).await.unwrap();
    let team = store.add_team(&admin, "Dispatch").await.unwrap().id;
    let editor = store.add_employee(&admin, "Teacher").await.unwrap().id;
    store
        .add_membership(&admin, editor, team, "owner")
        .await
        .unwrap();
    let token = store.employee_session(&admin, editor).await.unwrap();
    store.company_budget(&admin, 100).await.unwrap();
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Labels")
        .await
        .unwrap();
    store
        .set_collection_grant(
            &admin,
            collection,
            1,
            editor,
            Some(openemployee_store::CollectionGrant {
                principal_id: editor,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    let document = store
        .publish_knowledge(
            &admin,
            collection,
            0,
            KnowledgeDocument {
                external_id: "desk".into(),
                source_revision: "1".into(),
                title: "Parcel label steward".into(),
                authority: KnowledgeUse::Procedure,
                url: None,
                effective_from: None,
                effective_until: None,
                records: vec![KnowledgeRecord {
                    locator: "Procedure".into(),
                    text: "Parcel label steward: privately report damaged addresses.".into(),
                }],
            },
        )
        .await
        .unwrap();
    let (endpoint, provider) =
        model(store.clone(), admin.clone(), collection, document.object_id).await;
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Private model".into(),
                    endpoint,
                    model: "teaching".into(),
                    data: DataRule::AllAuthorized,
                    teams: [team].into(),
                    seats: Default::default(),
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: true,
                    max_call_micros: Some(5),
                },
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    let (origin, http) = serve(crate::api::router(
        store.clone(),
        None,
        crate::artifacts::Artifacts(None),
    ))
    .await;
    let path = format!("{origin}/api/v1/onboarding");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut book:Value=client.post(&path).bearer_auth(&token)
        .header("Idempotency-Key",Uuid::new_v4().to_string())
        .json(&json!({"team_id":team,"brief":{"title":"Parcel label steward",
            "inputs":[{"kind":"goal","text":"Privately report damaged labels."}]},"collections":[collection]}))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let id = book["id"].as_str().unwrap().to_owned();
    let version = |book: &Value| json!({"revision":book["revision"],"request_id":Uuid::new_v4()});
    let run = |book: &Value, operation: &str, short: bool| {
        client.post(format!("{path}/{id}/round")).bearer_auth(&token).json(&json!({
            "version":version(book),"operation":operation,"profile":profile,"use_interview_handbook":short,
            "longer_response":operation == "recommend"
        })).send()
    };
    assert_eq!(
        run(&book, "recommend", true).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    for round in 0..4 {
        let response = if round == 1 {
            client
                .post(format!("{path}/{id}/round"))
                .bearer_auth(&token)
                .json(&json!({
                    "version":version(&book),"operation":"recommend","profile":profile,
                    "longer_response":true, "retry_guidance":"direct_suggestions"
                }))
                .send()
                .await
                .unwrap()
        } else {
            run(&book, "recommend", false).await.unwrap()
        };
        book = response.error_for_status().unwrap().json().await.unwrap();
        if round == 1 {
            assert!(book["workbook"]["decisions"].get("dependencies").is_none());
            assert_eq!(book["workbook"]["pending"].as_array().unwrap().len(), 3);
        }
        if round == 0 {
            // The operator must still answer the pending questions. Do not
            // reserve a draft and wait for the model to discover the gap.
            assert_eq!(
                run(&book, "draft", true).await.unwrap().status(),
                StatusCode::CONFLICT
            );
            assert_eq!(
                store
                    .company_spend(&admin)
                    .await
                    .unwrap()
                    .processing_reservations,
                5
            );
        }
        let answers: Vec<_> = book["workbook"]["pending"]
            .as_array()
            .unwrap()
            .iter()
            .map(|q| {
                let answer = if q["topic"] == "authority" {
                    json!("Read only. Never dispatch a parcel.")
                } else {
                    q["recommendation"].clone()
                };
                json!({"topic":q["topic"],"answer":answer})
            })
            .collect();
        book = client
            .post(format!("{path}/{id}/answers"))
            .bearer_auth(&token)
            .json(&json!({"version":version(&book),"answers":answers}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
    }
    let bad = run(&book, "draft", false).await.unwrap();
    assert_eq!(bad.status(), StatusCode::CONFLICT);
    assert_eq!(
        bad.json::<Value>().await.unwrap()["error"]["code"],
        "interview_draft_missing"
    );
    let next: Value = run(&book, "draft", true)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let draft = &next["workbook"]["draft"];
    let lines = draft["handbook"].as_array().unwrap();
    assert_eq!(lines.len(), 11);
    let decisions = book["workbook"]["decisions"].as_object().unwrap();
    for (topic, decision) in decisions {
        let line = lines
            .iter()
            .find(|line| line["topic"] == topic.as_str())
            .unwrap();
        assert_eq!(line["guidance"], decision["answer"]);
        assert_eq!(line["evidence"], decision["evidence"]);
    }
    assert_eq!(decisions["outputs"]["confirmed"], false);
    assert!(
        decisions["outputs"]["evidence"][0]
            .as_str()
            .unwrap()
            .starts_with("citation:")
    );
    assert_eq!(decisions["authority"]["evidence"], json!([]));
    assert_eq!(draft["role"]["capabilities"], json!([]));
    assert_eq!(draft["scenarios"].as_array().unwrap().len(), 2);
    assert_eq!(draft["gaps"], json!(["Who covers weekends?"]));
    for operation in ["practice", "exercise"] {
        let invalid = client
            .post(format!("{path}/{id}/round"))
            .bearer_auth(&token)
            .json(&json!({
                "version":version(&next),"operation":operation,"profile":profile,
                "reviewed_digest":next["readiness"]["exercise_digest"],"longer_response":true
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        assert!(invalid.text().await.unwrap().contains("Longer replies"));
    }
    let guided = |book: &Value, operation: &str, short: bool| {
        client.post(format!("{path}/{id}/round")).bearer_auth(&token).json(&json!({
            "version":version(book),"operation":operation,"profile":profile,"use_interview_handbook":short,
            "retry_guidance":"short_draft_schema","longer_response":true
        })).send()
    };
    for (operation, short) in [("recommend", true), ("draft", false), ("practice", false)] {
        assert_eq!(
            guided(&next, operation, short).await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }
    let injected = guided(&next, "draft", true).await.unwrap();
    assert_eq!(injected.status(), StatusCode::CONFLICT);
    assert_eq!(
        injected.json::<Value>().await.unwrap()["error"]["code"],
        "interview_draft_extra"
    );
    let tools = guided(&next, "draft", true).await.unwrap();
    assert_eq!(tools.status(), StatusCode::CONFLICT);
    assert_eq!(
        tools.json::<Value>().await.unwrap()["error"]["code"],
        "interview_role_tools"
    );
    let revised: Value = guided(&next, "draft", true)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        revised["workbook"]["draft"]["gaps"],
        json!(["Which hub handles reroutes?", "Who covers weekends?"])
    );
    assert_eq!(revised["workbook"]["draft"]["handbook"], draft["handbook"]);
    let outline = |book: &Value, short: bool| {
        client.post(format!("{path}/{id}/round")).bearer_auth(&token).json(&json!({
            "version":version(book),"operation":"draft","profile":profile,"use_interview_handbook":short,
            "retry_guidance":"duty_outline"
        })).send()
    };
    assert_eq!(
        outline(&revised, false).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    for code in [
        "interview_draft_extra",
        "interview_draft_extra",
        "interview_duties",
        "interview_truncated",
    ] {
        let rejected = outline(&revised, true).await.unwrap();
        assert_eq!(rejected.status(), StatusCode::CONFLICT);
        assert_eq!(
            rejected.json::<Value>().await.unwrap()["error"]["code"],
            code
        );
    }
    let compact: Value = outline(&revised, true)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let proposal = &compact["workbook"]["draft"];
    assert_eq!(proposal["handbook"], draft["handbook"]);
    assert_eq!(proposal["gaps"], revised["workbook"]["draft"]["gaps"]);
    assert_eq!(proposal["role"]["capabilities"], json!([]));
    assert_eq!(proposal["scenarios"][0]["duty"], "duty-1");
    assert_eq!(proposal["scenarios"][0]["escalate"], false);
    assert_eq!(proposal["scenarios"][1]["escalate"], true);
    assert_eq!(
        proposal["scenarios"][1]["expected"],
        "Ask the dispatch lead."
    );
    let direct = |operation: &str, saved: bool, longer: bool| {
        client.post(format!("{path}/{id}/round")).bearer_auth(&token).json(&json!({
            "version":version(&compact),"operation":operation,"profile":profile,
            "use_interview_handbook":saved,"retry_guidance":"direct_duty_outline","longer_response":longer
        })).send()
    };
    for (operation, saved) in [("draft", false), ("recommend", true), ("practice", true)] {
        assert_eq!(
            direct(operation, saved, false).await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }
    let cutoff = direct("draft", true, false).await.unwrap();
    assert_eq!(cutoff.status(), StatusCode::CONFLICT);
    let reason: Value = cutoff.json().await.unwrap();
    assert_eq!(reason["error"]["code"], "interview_truncated");
    assert!(reason.to_string().contains("4,096"));
    let restored: Value = client
        .get(format!("{path}/{id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(restored, compact);
    let completed: Value = direct("draft", true, true)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(completed["workbook"]["draft"], *proposal);
    let withdrawn = outline(&completed, true).await.unwrap();
    assert_eq!(withdrawn.status(), StatusCode::CONFLICT);
    assert!(!withdrawn.text().await.unwrap().contains("parcel"));
    let (revision, drafts, calls, roles, seats): (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT revision FROM onboarding_sessions),
           (SELECT count(*) FROM onboarding_revisions WHERE change_kind='draft'),
           (SELECT count(*) FROM model_calls WHERE purpose='onboarding'),
           (SELECT count(*) FROM role_versions),(SELECT count(*) FROM seats)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(json!(revision), completed["revision"]);
    assert_eq!((drafts, calls, roles, seats), (4, 17, 0, 0));
    http.abort();
    provider.abort();
}
