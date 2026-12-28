use super::*;
use crate::artifacts::Artifacts;
use openemployee_store::{Keyring, RegisterModel, UsageQuery};
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[test]
fn chat_usage_exposes_only_measured_subsets_of_the_billed_totals() {
    let call = Outgoing {
        alias: "public".into(),
        operation: Operation::Chat,
        body: json!({}),
        max_output: None,
        use_completion_limit: false,
        encode_base64: false,
    };
    let counts = |usage: Value| {
        decode(
            &call,
            Uuid::nil(),
            json!({"choices":[{"message":{"content":"Reply"}}],"usage":usage}),
        )
        .unwrap()
        .get("usage")
        .cloned()
    };
    let mut reported = json!({
        "input_tokens":12, "output_tokens":6, "total_tokens":18, "cost":0.07,
        "input_tokens_details":{"cached_tokens":0,"provider_id":"private"},
        "output_tokens_details":{"reasoning_tokens":4,"trace":"private"}
    });
    assert_eq!(
        counts(reported.clone()),
        Some(json!({
            "prompt_tokens":12, "completion_tokens":6, "total_tokens":18,
            "prompt_tokens_details":{"cached_tokens":0},
            "completion_tokens_details":{"reasoning_tokens":4}
        }))
    );
    reported["input_tokens_details"]["cached_tokens"] = Value::Null;
    assert!(
        counts(reported.clone())
            .unwrap()
            .get("prompt_tokens_details")
            .is_none()
    );
    reported["output_tokens_details"]["reasoning_tokens"] = json!(7);
    assert_eq!(counts(reported), None);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn external_llm_clients_are_bounded_and_never_become_workers(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Gateway", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    store.company_budget(&admin, 1000).await.unwrap();
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Arc::new(Keyring::load(&path).unwrap());
    std::fs::remove_file(path).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let profile=store.register_model(&admin,RegisterModel{
        profile:serde_json::from_value(json!({"label":"Internal fixture","model":"hidden-provider-model",
            "endpoint":format!("{host}/provider"),"data":{"scope":"all_authorized"},"max_call_micros":10})).unwrap(),
        credential:Some("private-provider-credential".into()),
    },Some(&key)).await.unwrap().id;
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let db = store.clone();
    let app=crate::api::router(store.clone(),Some(key),Artifacts(None))
        .route("/provider",post(move|headers:HeaderMap,Json(body):Json<Value>|{
            let count=seen.clone();
            let db=db.clone();
            async move{
                count.fetch_add(1,Ordering::SeqCst);
                assert_eq!(headers[header::AUTHORIZATION],"Bearer private-provider-credential");
                assert!(!headers.contains_key("idempotency-key") && !headers.contains_key("x-service-private"));
                assert_eq!(body["model"],"hidden-provider-model");
                let mut response=if body.get("input").is_some(){
                    assert_eq!(body["encoding_format"],"float");
                    json!({"data":[{"index":0,"embedding":[0.25,0.75]}],"usage":{"prompt_tokens":5,"total_tokens":5}})
                }else{
                    assert_eq!(body["max_tokens"],40);
                    assert_eq!(body["stream"],false);
                    let content=match body["messages"][0]["content"].as_str().unwrap(){
                        "revoke"=>{
                            sqlx::query("UPDATE gateway_keys SET revoked_at=clock_timestamp()").execute(db.postgres()).await.unwrap();
                            "Do not release"
                        }
                        "secret"=>"private-provider-credential",
                        _=>"Public result"
                    };
                    json!({"choices":[{"message":{"role":"assistant","content":content},"finish_reason":"stop"}],
                        "model":"hidden-provider-model","internal":"sensitive billing metadata",
                        "usage":{"prompt_tokens":15,"completion_tokens":8,"total_tokens":23,"cost":0.07}})
                };
                let status=match body["messages"][0]["content"].as_str() {
                    Some("partial")=>StatusCode::PARTIAL_CONTENT,
                    Some("filtered")=>{
                        response["choices"][0]["finish_reason"]=json!("content_filter");
                        StatusCode::OK
                    }
                    _=>StatusCode::OK,
                };
                (status,[("x-litellm-response-cost","0.000003")],Json(response))
            }
        }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let root = format!("{host}/api/v1/gateway");
    let expiry = Utc::now() + chrono::Duration::hours(2);
    let config = json!({"label":"Application A","expires_at":expiry,"requests_per_minute":7,"daily_ceiling":1000,
        "daily_tokens":10000,"max_output_tokens":40,"models":[{"alias":"assistant","operation":"chat","profile_id":profile},
        {"alias":"vector","operation":"embeddings","profile_id":profile}]});
    let response = http
        .post(format!("{root}/services"))
        .bearer_auth(&token)
        .json(&config)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let service: Value = response.json().await.unwrap();
    let service = format!("{root}/services/{}", service["id"].as_str().unwrap());
    let key_url = format!("{service}/keys");
    let issue = || {
        http.post(&key_url)
            .bearer_auth(&token)
            .json(&json!({"expires_at":expiry}))
            .send()
    };
    let issued = issue().await.unwrap();
    assert_eq!(issued.headers()[header::CACHE_CONTROL], "private, no-store");
    let issued: Value = issued.json().await.unwrap();
    let secret = issued["secret"].as_str().unwrap();
    let list = http
        .get(format!("{root}/v1/models"))
        .bearer_auth(secret)
        .send()
        .await
        .unwrap();
    assert_eq!(list.status(), StatusCode::OK);
    let aliases = list.text().await.unwrap();
    assert!(
        aliases.contains("assistant")
            && aliases.contains("vector")
            && !aliases.contains("hidden-provider-model")
            && !aliases.contains(&profile.to_string())
    );
    for endpoint in [
        "session",
        "seats",
        "tasks",
        "gateway/services",
        "knowledge/collections",
    ] {
        assert_eq!(
            http.get(format!("{host}/api/v1/{endpoint}"))
                .bearer_auth(secret)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let chat_url = format!("{root}/v1/chat/completions");
    let data =
        |content: &str| json!({"model":"assistant","messages":[{"role":"user","content":content}]});
    let call = |id: Uuid, body: Value| {
        http.post(&chat_url)
            .bearer_auth(secret)
            .header("Idempotency-Key", id.to_string())
            .header("x-service-private", "not forwarded")
            .json(&body)
            .send()
    };
    let mut tools = data("hello");
    tools["tools"] = json!([]);
    assert_eq!(
        call(Uuid::new_v4(), tools).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let mut wrong_mode = data("hello");
    wrong_mode["model"] = json!("vector");
    assert_eq!(
        call(Uuid::new_v4(), wrong_mode).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(Uuid::new_v4(), data(secret)).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let part = |text: &str| json!({"type":"text","text":text});
    let multipart =
        |parts: Value| json!({"model":"assistant","messages":[{"role":"user","content":parts}]});
    for parts in [
        json!([]),
        json!([part("   ")]),
        json!([part("ok"), part("")]),
        json!([part("ok"),{"type":"image_url","image_url":{"url":"unused"}}]),
        json!([{"type":"text","text":"ok","extra":true}]),
        json!([{"type":"audio","text":"ignored"}]),
        json!([part(&secret[..8]), part(&secret[8..])]),
        json!(vec![part("a"); 129]),
    ] {
        assert_eq!(
            call(Uuid::new_v4(), multipart(parts))
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let request = Uuid::new_v4();
    let response = call(request, data("only-synthetic-input")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!response.headers().contains_key("x-litellm-response-cost"));
    let result: Value = response.json().await.unwrap();
    assert_eq!(result["choices"][0]["message"]["content"], "Public result");
    assert_eq!(result["usage"]["total_tokens"], 23);
    assert!(
        result["usage"].get("cost").is_none()
            && !result.to_string().contains("sensitive billing metadata")
    );
    assert_eq!(
        call(request, data("different")).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let mut streamed = data("stream");
    streamed["stream"] = json!(true);
    streamed["stream_options"] = json!({"include_usage":true});
    let frames = call(Uuid::new_v4(), streamed)
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        frames.contains("Public result")
            && frames.contains("prompt_tokens")
            && frames.ends_with("data: [DONE]\n\n")
    );
    let embedding: Value = http
        .post(format!("{root}/v1/embeddings"))
        .bearer_auth(secret)
        .header("Idempotency-Key", Uuid::new_v4().to_string())
        .json(
            &json!({"model":"vector","input":["sample"],"encoding_format":"base64","dimensions":2}),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(embedding["data"][0]["embedding"], "AACAPgAAQD8=");
    for input in ["secret", "partial", "filtered"] {
        let mut request = data(input);
        request["stream"] = json!(true);
        let reply = call(Uuid::new_v4(), request).await.unwrap();
        assert_eq!(reply.status(), StatusCode::BAD_GATEWAY);
        let error: Value = reply.json().await.unwrap();
        assert_eq!(error["error"]["code"], "provider_error");
        assert!(!error.to_string().contains("Public result"));
    }
    // Only the exact concatenation triggers the provider's withdrawal.
    let revoked = call(Uuid::new_v4(), multipart(json!([part("re"), part("voke")])))
        .await
        .unwrap();
    assert_eq!(revoked.status(), StatusCode::UNAUTHORIZED);
    assert!(!revoked.text().await.unwrap().contains("Do not release"));
    let another: Value = issue().await.unwrap().json().await.unwrap();
    assert_eq!(
        http.post(&chat_url)
            .bearer_auth(another["secret"].as_str().unwrap())
            .header("Idempotency-Key", Uuid::new_v4().to_string())
            .json(&data("limited"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(calls.load(Ordering::SeqCst), 7);
    let usage = store
        .usage_report(
            &admin,
            UsageQuery {
                purpose: Some("gateway".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let stats = usage["series"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["dimension"] == "total")
        .unwrap();
    assert_eq!(stats["calls"], 7);
    assert_eq!(stats["reported_nanos"], 21000);
    assert_eq!(stats["failed"], 3);
    // The credential echo and partial body cannot establish token counts.
    assert_eq!(stats["metered"], 5);
    assert_eq!(usage["budget"]["processing_reservations"], 70);
    assert!(!usage.to_string().contains("only-synthetic-input"));
    assert_eq!(
        http.delete(&service)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    server.abort();
}
