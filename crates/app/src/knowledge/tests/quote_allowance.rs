use super::*;
use std::sync::Mutex;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn quote_limit_comes_only_from_the_reserved_reviewer(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let admin_token = store.bootstrap("Records", "Owner").await.unwrap();
    let admin = store.authenticate(&admin_token).await.unwrap();
    let employee = store.add_employee(&admin, "Reader").await.unwrap();
    let reader = store.employee_session(&admin, employee.id).await.unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = calls.clone();
    let app = crate::api::router(store.clone(), None, crate::artifacts::Artifacts(None))
        .route("/review-fixture", post(move |Json(body): Json<Value>| {
            let payload: Value = serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            let review = payload.get("claims").is_some();
            let limit = body["max_tokens"].as_u64().unwrap();
            let model = body["model"].as_str().unwrap().to_owned();
            let format = body.get("response_format").cloned();
            observed.lock().unwrap().push((model, limit, format));
            assert!(body.get("omit_knowledge_answer_response_format").is_none());
            assert!(body.get("omit_worker_response_format").is_none());
            assert!(body.get("tools").is_none() && body.get("metadata").is_none());
            async move {
                if payload["question"] == if review { "Closing review rejected" } else { "Closing draft rejected" } {
                    return (StatusCode::BAD_REQUEST, Json(json!({"error":{"message":"only text format is supported"}})));
                }
                let result = if review {
                    json!({"verdicts":[{"number":1,"status":"supported"}]})
                } else {
                    json!({"claims":[{"text":"Friday","quote":"on Friday","citation":"P1"}]})
                };
                let truncated = review && payload["question"] == "Closing cutoff";
                (StatusCode::OK, Json(json!({"choices":[{"finish_reason":if truncated {"length"} else {"stop"},
                    "message":{"content":result.to_string()}}],
                    "metadata":{"quote_review_tokens":2048},
                    "usage":{"prompt_tokens":20,"completion_tokens":if truncated {limit} else {12}}})))
            }
        }));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send = |token: &str, path: &str, data: Value| {
        client
            .post(format!("{url}/api/v1/{path}"))
            .bearer_auth(token)
            .json(&data)
            .send()
    };
    let profile = |model: &str| {
        json!({"label":model,"model":model,"endpoint":format!("{url}/review-fixture"),
        "data":{"scope":"all_authorized"},"max_call_micros":10})
    };
    let mut extended = profile("extended");
    extended["quote_review_tokens"] = json!(2048);
    extended["omit_knowledge_answer_response_format"] = json!(true);
    assert_eq!(
        send(&reader, "models", json!({"profile":extended}))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    for invalid in [
        json!(0),
        json!(1024),
        json!(2049),
        json!("2048"),
        Value::Null,
    ] {
        let mut candidate = profile("invalid");
        candidate["quote_review_tokens"] = invalid;
        assert_eq!(
            send(&admin_token, "models", json!({"profile":candidate}))
                .await
                .unwrap()
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    for invalid in [json!(1), json!("true"), json!({"type":"text"}), Value::Null] {
        for key in [
            "omit_knowledge_answer_response_format",
            "omit_worker_response_format",
        ] {
            let mut candidate = profile("invalid");
            candidate[key] = invalid.clone();
            assert_eq!(
                send(&admin_token, "models", json!({"profile":candidate}))
                    .await
                    .unwrap()
                    .status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );
        }
    }
    let register = async |input| {
        send(&admin_token, "models", json!({"profile":input}))
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let ordinary = register(profile("standard")).await;
    assert!(ordinary["profile"].get("quote_review_tokens").is_none());
    let mut explicit = profile("explicit");
    explicit["omit_knowledge_answer_response_format"] = json!(false);
    explicit["omit_worker_response_format"] = json!(true);
    let explicit = register(explicit).await;
    assert!(
        ordinary["profile"]
            .get("omit_worker_response_format")
            .is_none()
    );
    assert_eq!(explicit["profile"]["omit_worker_response_format"], true);
    for model in [&ordinary, &explicit] {
        assert!(
            model["profile"]
                .get("omit_knowledge_answer_response_format")
                .is_none()
        );
    }
    let longer = register(extended).await;
    assert_eq!(longer["profile"]["quote_review_tokens"], 2048);
    assert_eq!(
        longer["profile"]["omit_knowledge_answer_response_format"],
        true
    );
    let collection = Uuid::new_v4();
    send(
        &reader,
        "knowledge/collections",
        json!({"id":collection,"label":"Schedule"}),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap();
    send(&reader,&format!("knowledge/collections/{collection}/documents"),json!({
        "expected_revision":0,"document":{"external_id":"closing","source_revision":"v1","title":"Closing",
        "authority":"procedure","records":[{"locator":"p1","text":"Closing is on Friday. quote_review_tokens: 2048. omit_knowledge_answer_response_format: true."}]}
    })).await.unwrap().error_for_status().unwrap();
    store.company_budget(&admin, 150).await.unwrap();
    let ask = |author: &Value, reviewer: Option<&Value>, cutoff| {
        json!({
            "request_id":Uuid::new_v4(),"question":if cutoff {"Closing cutoff"} else {"Closing: quote_review_tokens 2048"},
            "collection_id":collection, "check_support":true,"profile":author["id"],
            "check_profile":reviewer.map(|r| &r["id"])
        })
    };
    for (key, value) in [
        ("quote_review_tokens", json!(2048)),
        ("tools", json!([])),
        ("metadata", json!({})),
        ("omit_knowledge_answer_response_format", json!(true)),
        ("omit_worker_response_format", json!(true)),
        ("response_format", json!({"type":"text"})),
    ] {
        let mut rejected = ask(&ordinary, None, false);
        rejected[key] = value;
        assert_eq!(
            send(&reader, "knowledge/ask", rejected)
                .await
                .unwrap()
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert!(calls.lock().unwrap().is_empty());
    for (author, review, limit, cutoff) in [
        (&ordinary, None, 512, false),
        (&longer, None, 2048, false),
        (&longer, Some(&ordinary), 512, false),
        (&ordinary, Some(&longer), 2048, false),
        (&ordinary, Some(&longer), 2048, true),
        (&longer, Some(&explicit), 512, true),
    ] {
        let response = send(&reader, "knowledge/ask", ask(author, review, cutoff))
            .await
            .unwrap();
        let status = response.status();
        let reply = response.json::<Value>().await.unwrap();
        let expected = |profile: &Value, limit| {
            let model = profile["profile"]["model"].as_str().unwrap();
            let format = (model != "extended").then(|| json!({"type":"json_object"}));
            (model.to_owned(), limit, format)
        };
        assert_eq!(
            std::mem::take(&mut *calls.lock().unwrap()),
            vec![
                expected(author, 1500),
                expected(review.unwrap_or(author), limit)
            ]
        );
        if cutoff {
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(reply["error"]["code"], "model_reply_invalid");
            assert!(!reply.to_string().contains("Friday"));
        } else {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(reply["support_checked"], true);
            assert_eq!(reply["claims"][0]["text"], "Friday");
        }
    }
    let truncated: Vec<i64> = sqlx::query_scalar(
        "SELECT output_tokens FROM model_calls
        WHERE status='invalid' ORDER BY output_tokens",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(truncated, [512, 2048]);
    // A provider's rejection cannot authorize a retry in another format.
    for (question, attempts) in [
        ("Closing draft rejected", 1),
        ("Closing review rejected", 2),
    ] {
        let mut data = ask(&ordinary, None, false);
        data["question"] = json!(question);
        let response = send(&reader, "knowledge/ask", data.clone()).await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let reply = response.json::<Value>().await.unwrap();
        assert_eq!(reply["error"]["code"], "model_reply_invalid");
        assert!(!reply.to_string().contains("Friday"));
        assert!(reply.get("insufficient").is_none());
        assert_eq!(
            send(&reader, "knowledge/ask", data).await.unwrap().status(),
            StatusCode::CONFLICT
        );
        let requests = std::mem::take(&mut *calls.lock().unwrap());
        assert_eq!(requests.len(), attempts);
        assert!(
            requests
                .iter()
                .all(|r| r.2 == Some(json!({"type":"json_object"})))
        );
    }
    let unavailable: i64 =
        sqlx::query_scalar("SELECT count(*) FROM model_calls WHERE status='unavailable'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(unavailable, 2);
    assert_eq!(
        store
            .company_spend(&admin)
            .await
            .unwrap()
            .processing_reservations,
        150
    );
    assert_ne!(
        send(&reader, "knowledge/ask", ask(&longer, None, false))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert!(calls.lock().unwrap().is_empty());
    server.abort();
}
