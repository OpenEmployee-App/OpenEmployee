use super::*;
mod quote_allowance;
mod record_alignment;
use crate::api::CredentialKey;
use axum::Extension;
use openemployee_store::RegisterModel;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn employee_questions_recheck_uncited_inputs_and_reject_fabricated_quotes(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Source", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let member = store.add_employee(&admin, "Editor").await.unwrap();
    let session = store.employee_session(&admin, member.id).await.unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let collection = Uuid::new_v4();
    let db = store.clone();
    let reviews = Arc::new(AtomicUsize::new(0));
    let review_calls = reviews.clone();
    let app=routes().route("/checker",post(move |Json(body):Json<Value>| {
        review_calls.fetch_add(1,Ordering::SeqCst);
        async move {
            assert_eq!(body["model"],"reviewer");
            assert!(body.get("response_format").is_none());
            let input:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            assert_eq!(input["claims"],json!([{"number":1,"draft":"Thirty days","quote":"thirty days"}]));
            assert_eq!(input.as_object().unwrap().len(),2);
            assert_eq!(input["question"],"Check separately");
            assert!(!body.to_string().contains("Renew by mail"));
            let verdict=json!({"verdicts":[{"number":1,"status":"insufficient"}]});
            Json(json!({"choices":[{"message":{"content":verdict.to_string()}}]}))
        }
    })).route("/model",post(move |Json(body):Json<Value>|{
        let n=calls.fetch_add(1,Ordering::SeqCst);
        let db=db.clone();
        async move{
            assert!(body.get("response_format").is_none());
            let payload:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            let question=payload["question"].as_str().unwrap();
            let review = payload.get("claims").is_some();
            if matches!((question,review), ("Prose draft",false) | ("Prose review",true) |
                ("Draft tool request",false) | ("Review tool request",true)) {
                let valid = if review {
                    json!({"verdicts":[{"number":1,"status":"supported"}]})
                } else {
                    json!({"claims":[]})
                };
                let reply = if question.starts_with("Prose") {
                    json!({"content":format!("Here you go: {valid}")})
                } else {
                    json!({"content":valid.to_string(),"tool_calls":[{"name":"send"}]})
                };
                return Json(json!({"choices":[{"message":reply}]}));
            }
            if let Some(claims)=payload.get("claims") {
                let expected = if question == "Full amount" {
                    assert!(!body.to_string().contains("Internal routing"));
                    assert!(!body.to_string().contains("Processing fee"));
                    json!([{"number":1,"draft":"Renewal limit","quote":"18\u{a0}750,25"}])
                } else {
                    json!([{"number":1,"draft":"Thirty days","quote":"thirty days"}])
                };
                assert_eq!(claims,&expected);
                assert!(payload.get("evidence").is_none());
                if question=="Withdraw during check" {
                    sqlx::query("UPDATE knowledge_objects SET removed=true WHERE collection_id=$1 AND external_id='note'")
                        .bind(collection).execute(db.postgres()).await.unwrap();
                }
                let verdict=json!({"verdicts":[{"number":if question=="Invent claim"{2}else{1},
                    "status":if question=="Different subject"{"insufficient"}else{"supported"}}]});
                if question=="Review cut short" {
                    return Json(json!({"choices":[{"finish_reason":"length","message":{"content":verdict.to_string()}}],
                        "usage":{"prompt_tokens":80,"completion_tokens":512}}));
                }
                return Json(json!({"choices":[{"message":{"content":verdict.to_string()}}]}));
            }
            let inputs=payload["evidence"].as_array().unwrap();
            assert_eq!(inputs.len(),2);
            assert!(body.get("tools").is_none());
            if question=="No proposed answer" {
                return Json(json!({"choices":[{"message":{"content":"{\"claims\":[]}"}}]}));
            }
            let first=inputs.iter().find(|p|p["title"]=="Procedure").unwrap();
            assert!(matches!(first["citation"].as_str(), Some("P1" | "P2")));
            let citation = if n==3 { json!("P01") } else { first["citation"].clone() };
            let (text, quote) = match question {
                "Partial quote" => ("Thirty days", "thirty day"),
                "Partial amount" => ("Renewal limit", "750,25"),
                "Full amount" => ("Renewal limit", "18\u{a0}750,25"),
                _ if n == 2 => ("Thirty days", "invented"),
                _ => ("Thirty days", "thirty days"),
            };
            let claim=json!({"text":text,"quote":quote,"citation":citation});
            if question=="Answer cut short" {
                return Json(json!({"choices":[{"finish_reason":"length","message":{"content":json!({"claims":[claim]}).to_string()}}],
                    "usage":{"prompt_tokens":100,"completion_tokens":1500}}));
            }
            Json(json!({"choices":[{"message":{"content":json!({"claims":[claim]}).to_string()}}],
                "usage":{"prompt_tokens":100,"completion_tokens":15}}))
        }
    })).layer(Extension(CredentialKey(None))).with_state(store.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: serde_json::from_value(
                    json!({"label":"Local","model":"test","endpoint":format!("{base}/model"),
        "data":{"scope":"all_authorized"},"max_call_micros":10,"omit_knowledge_answer_response_format":true}),
                )
                .unwrap(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    store.company_budget(&admin, 290).await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let root = format!("{base}/api/v1/knowledge");
    let send = |path: &str, data: Value| {
        client
            .post(format!("{root}/{path}"))
            .bearer_auth(&session)
            .json(&data)
            .send()
    };
    assert_eq!(
        client
            .get(format!("{root}/catalog"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let resp = send("collections", json!({"id":collection,"label":"Local"}))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[header::CACHE_CONTROL], "private, no-store");
    for (id, title, text) in [
        (
            "policy",
            "Procedure",
            "Renew within thirty days. Limit: 18\u{a0}750,25. Internal routing: set B.",
        ),
        ("note", "Note", "Renew by mail. Processing fee: 750,25."),
    ] {
        let receipt=send(&format!("collections/{collection}/documents"),json!({
            "expected_revision":0,"document":{"external_id":id,"source_revision":"v1","title":title,
            "authority":"procedure","records":[{"locator":"p1","text":text}]}
        })).await.unwrap();
        assert_eq!(receipt.status(), StatusCode::OK);
    }
    let ask = |previous: Option<Uuid>, q: &str| {
        send(
            "ask",
            json!({"request_id":Uuid::new_v4(),"profile":profile,
        "question":q,"previous":previous}),
        )
    };
    let none: Value = ask(None, "missing").await.unwrap().json().await.unwrap();
    assert_eq!(none["insufficient"], true);
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let first: Value = ask(None, "When should we renew?")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["claims"][0]["quote"], "thirty days", "{first}");
    let reference: Uuid = serde_json::from_value(first["claims"][0]["citation"].clone()).unwrap();
    let passage: Value = client
        .get(format!("{root}/citations/{reference}"))
        .bearer_auth(&session)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(passage["external_id"], "policy");
    let id = serde_json::from_value::<Uuid>(first["evidence"].clone()).unwrap();
    let url = format!("{root}/evidence/{id}");
    assert_eq!(
        client
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        ask(Some(id), "What about the deadline?")
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        ask(Some(id), "Another question").await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        ask(Some(id), "Invalid citation alias")
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let checked = |question: &str, request_id: Uuid| {
        send(
            "ask",
            json!({
                "previous":id,"question":question,"profile":profile,"request_id":request_id,"check_support":true
            }),
        )
    };
    let once = Uuid::new_v4();
    let positive: Value = checked("Confirm deadline", once)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(positive["support_checked"], true);
    assert_eq!(positive["claims"][0]["citation"], reference.to_string());
    assert_eq!(
        checked("Confirm deadline", once).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let withheld: Value = checked("Different subject", Uuid::new_v4())
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(withheld["support_checked"], true);
    assert_eq!(withheld["insufficient"], true);
    assert_eq!(withheld["claims"], json!([]));
    assert!(!withheld.to_string().contains("thirty days"));
    let none: Value = checked("No proposed answer", Uuid::new_v4())
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(none["support_checked"], false);
    let register = |data: Value| {
        store.register_model(
            &admin,
            RegisterModel {
                profile: serde_json::from_value(json!({
                    "label":"Reviewer","model":"reviewer","endpoint":format!("{base}/checker"),
                    "data":data,"max_call_micros":20,"omit_knowledge_answer_response_format":true
                }))
                .unwrap(),
                credential: None,
            },
            None,
        )
    };
    let restricted = register(json!({"scope":"sources","names":["knowledge.search"]}))
        .await
        .unwrap()
        .id;
    let independent = register(json!({"scope":"all_authorized"}))
        .await
        .unwrap()
        .id;
    let verify = |reviewer: Uuid, enabled: bool| {
        send(
            "ask",
            json!({
                "previous":id,"question":"Check separately","profile":profile,
                "request_id":Uuid::new_v4(),"check_support":enabled,"check_profile":reviewer
            }),
        )
    };
    let before = count.load(Ordering::SeqCst);
    assert_eq!(
        verify(independent, false).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        verify(restricted, true).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(count.load(Ordering::SeqCst), before);
    assert_eq!(reviews.load(Ordering::SeqCst), 0);
    let rejected: Value = verify(independent, true)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rejected["claims"], json!([]));
    assert_eq!(rejected["support_checked"], true);
    assert_eq!(count.load(Ordering::SeqCst), before + 1);
    assert_eq!(reviews.load(Ordering::SeqCst), 1);
    for (question, attempts) in [
        ("Partial quote", 1),
        // This value appears whole in the other excerpt, not the cited one.
        ("Partial amount", 1),
        ("Answer cut short", 1),
        ("Review cut short", 2),
        ("Prose draft", 1),
        ("Prose review", 2),
        ("Draft tool request", 1),
        ("Review tool request", 2),
    ] {
        let before = count.load(Ordering::SeqCst);
        let response = checked(question, Uuid::new_v4()).await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let failure = response.json::<Value>().await.unwrap();
        assert_eq!(failure["error"]["code"], "model_reply_invalid");
        assert!(!failure.to_string().contains("Thirty days"));
        assert!(!failure.to_string().contains("750,25"));
        assert!(failure.get("insufficient").is_none());
        assert_eq!(count.load(Ordering::SeqCst), before + attempts);
    }
    let amount: Value = checked("Full amount", Uuid::new_v4())
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(amount["support_checked"], true);
    assert_eq!(amount["claims"][0]["citation"], reference.to_string());
    assert_eq!(amount["claims"][0]["quote"], "18\u{a0}750,25");
    let truncated: Vec<i64> = sqlx::query_scalar(
        "SELECT output_tokens FROM model_calls WHERE status='invalid'
         AND output_tokens IN (512,1500) ORDER BY output_tokens",
    )
    .fetch_all(store.postgres())
    .await
    .unwrap();
    assert_eq!(truncated, [512, 1500]);
    assert_eq!(
        checked("Invent claim", Uuid::new_v4())
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        checked("Withdraw during check", Uuid::new_v4())
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        ask(Some(id), "Repeat").await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(count.load(Ordering::SeqCst), 27);
    assert_eq!(
        store
            .company_spend(&admin)
            .await
            .unwrap()
            .processing_reservations,
        290
    );
    let history = client
        .get(format!("{root}/history"))
        .bearer_auth(&session)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!history.contains("Renew") && !history.contains("deadline"));
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn knowledge_source_personal_reads_never_reuse_the_scan_identity(pool: sqlx::PgPool) {
    use openemployee_store::Keyring;
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let local = store.bootstrap("Company", "Administrator").await.unwrap();
    let admin = store.authenticate(&local).await.unwrap();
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
    let reads = Arc::new(AtomicUsize::new(0));
    let calls = reads.clone();
    let db = store.clone();
    let app=routes()
        .route("/repos/company/app",get(|headers:HeaderMap|async move{
            assert_eq!(headers[header::AUTHORIZATION],"Bearer personal-credential");
            Json(json!({"full_name":"company/app"}))
        }))
        .route("/repos/company/app/issues",get(|headers:HeaderMap|async move{
            assert_eq!(headers[header::AUTHORIZATION],"Bearer indexer-credential");
            Json(vec![repository_tests::github_row(&headers,"company/app",json!({"number":17,"state":"open","title":"Work item","body":"Confidential source proof",
                "updated_at":"2026-01-10T10:00:00Z"}))])
        }))
        .route("/repos/company/app/issues/17",get(move|headers:HeaderMap|{
            let n=calls.fetch_add(1,Ordering::SeqCst);
            let store=db.clone();
            async move{
                assert_eq!(headers[header::AUTHORIZATION],"Bearer personal-credential");
                if n==5{
                    sqlx::query("UPDATE knowledge_identities SET revoked_at=now()").execute(store.postgres()).await.unwrap();
                }
                let mut row=repository_tests::github_row(&headers,"company/app",json!({"number":17,"state":"open","title":"Work item","body":if n==4{"Changed"}else{"Confidential source proof"},
                    "updated_at":"2026-01-10T10:00:00Z"}));
                if n==2 {
                    row["pull_request"]=json!({"url":format!("http://{}/repos/company/other/pulls/17",headers[header::HOST].to_str().unwrap())});
                }
                Json(row)
            }
        })).layer(Extension(CredentialKey(Some(key.clone())))).with_state(store.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = |token: &str, path: &str, data: Value| {
        client
            .post(format!("{host}/api/v1/knowledge/{path}"))
            .bearer_auth(token)
            .json(&data)
            .send()
    };
    for (provider, endpoint, expected) in [
        ("imap", "imaps://mail.example.org:993", StatusCode::OK),
        (
            "imap",
            "imap://mail.example.org",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "imap",
            "https://mail.example.org",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "imap",
            "imaps://user@mail.example.org:993",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "github.issues",
            "imaps://mail.example.org:993",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let status = post(
            &local,
            "sources",
            json!({"label":"Endpoint check","provider":provider,"endpoint":endpoint}),
        )
        .await
        .unwrap()
        .status();
        assert_eq!(status, expected, "{provider} {endpoint}");
    }
    let source: Value = post(
        &local,
        "sources",
        json!({"label":"Issues","provider":"github.issues",
        "endpoint":format!("{host}/repos/company/app"),"index_credential":"indexer-credential"}),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    let id = source["id"].as_str().unwrap();
    let collection: Value = post(
        &local,
        &format!("sources/{id}/select"),
        json!({"label":"Development",
        "external_id":"issues","synchronized":true}),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    let bind = |token: &str| {
        post(
            token,
            &format!("sources/{id}/bind"),
            json!({"principal_id":admin.id(),
        "subject":"employee","credential":"personal-credential","expires_at":Utc::now()+chrono::Duration::hours(1)}),
        )
    };
    assert_eq!(bind(&local).await.unwrap().status(), StatusCode::FORBIDDEN);
    let personal = store.recovery_session(admin.id()).await.unwrap();
    // Only this separate fixture session carries an independent proof.
    sqlx::query(
        "UPDATE sessions SET proof_kind='oidc' WHERE session_id=(SELECT session_id FROM sessions
        WHERE digest=$1)",
    )
    .bind({
        use sha2::Digest;
        sha2::Sha256::digest(personal.as_bytes()).to_vec()
    })
    .execute(&pool)
    .await
    .unwrap();
    bind(&personal).await.unwrap().error_for_status().unwrap();
    let discover = |token: &str| {
        post(
            token,
            &format!("sources/{id}/fetch"),
            json!({"operation":"discover"}),
        )
    };
    assert_eq!(
        discover(&local).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let discovered: Value = discover(&personal)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        discovered["items"],
        json!([{"id":"issues","name":"company/app issues"}])
    );
    let fetch = |token: &str| {
        post(
            token,
            &format!("sources/{id}/fetch"),
            json!({"operation":"read","item":"17","collection":collection["id"]}),
        )
    };
    assert_eq!(fetch(&local).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    let result: Value = fetch(&personal)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(result["items"][0]["revision"].as_str().unwrap().len(), 64);
    assert!(
        result["items"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Confidential")
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM knowledge_passages")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert!(poll(&store, &key).await.unwrap());
    assert!(!poll(&store, &key).await.unwrap());
    let lookup = |token: &str| {
        post(
            token,
            &format!("collections/{}/lookup", collection["id"].as_str().unwrap()),
            json!({"query":"confidential"}),
        )
    };
    assert_eq!(
        lookup(&local).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let current: Value = lookup(&personal)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(current[0]["revision"], result["items"][0]["revision"]);
    let find = |token: &str| {
        post(
            token,
            "search",
            json!({"query":"confidential","collection_id":collection["id"]}),
        )
    };
    // Invalid authentication is not an authorized empty result. Do not
    // persist a search or hand the caller a history ID for that request.
    let invalid = find("not-a-session").await.unwrap();
    assert_eq!(invalid.status(), StatusCode::UNAUTHORIZED);
    assert!(!invalid.headers().contains_key("x-openemployee-search-id"));
    let visible: Value = find(&personal)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(visible[0]["external_id"], "17");
    assert_eq!(visible[0]["origin"], "synchronized");
    let hidden = find(&local).await.unwrap().error_for_status().unwrap();
    assert!(hidden.headers().contains_key("x-openemployee-search-id"));
    let hidden: Value = hidden.json().await.unwrap();
    assert_eq!(
        hidden,
        json!([]),
        "an administrator-issued session cannot borrow a verified personal read"
    );
    // A mismatched PR marker is a denial, not a new readable item. Even
    // an earlier, valid personal read must no longer authorize this citation.
    let mixed: Value = lookup(&personal)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mixed, json!([]));
    let stale: Value = find(&personal).await.unwrap().json().await.unwrap();
    assert_eq!(stale, json!([]));
    let restored: Value = lookup(&personal)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(restored, current);
    let changed: Value = lookup(&personal)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(changed, json!([]));
    let stale: Value = find(&personal)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        stale,
        json!([]),
        "a changed upstream revision invalidates the prior proof"
    );
    let denied = lookup(&personal).await.unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert!(!denied.text().await.unwrap().contains("Confidential"));
    assert_eq!(
        fetch(&personal).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        discover(&personal).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(reads.load(Ordering::SeqCst), 6);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM knowledge_passages")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn worker_research_rehydrates_scoped_results_and_declines_revoked_evidence(
    pool: sqlx::PgPool,
) {
    use crate::execute::Runtime;
    use openemployee_store::{CollectionGrant, ResearchPolicy, ResearchSettings, Step};
    let rounds = Arc::new(AtomicUsize::new(0));
    let calls = rounds.clone();
    let app=Router::new().route("/model",post(move|Json(body):Json<Value>|{
        let turn=calls.fetch_add(1,Ordering::SeqCst);
        async move{
            let request:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            let context=&request["knowledge"];
            assert!(!context.to_string().contains("Out of scope"));
            let action=match turn{
                0=>{
                    assert!(context.to_string().contains("main policy"));
                    json!({"kind":"research","request":{"action":"search","query":"exception"}})
                },
                1=>{
                    assert!(context.to_string().contains("Needs signoff"));
                    assert_eq!(context["searches_remaining"],2);
                    json!({"kind":"research","request":{"action":"expand","citation":context["passages"][0]["citation"]}})
                },
                _=>panic!("stale context must not reach the model"),
            };
            Json(json!({"choices":[{"message":{"content":action.to_string()}}]}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, seat) =
        crate::workspace::tests::workspace_fixture(pool.clone(), &endpoint, &["document.read"])
            .await;
    let settings = store.research_settings(&admin, seat).await.unwrap();
    let worker: Uuid = serde_json::from_value(settings["principal_id"].clone()).unwrap();
    let collection = Uuid::new_v4();
    let other = Uuid::new_v4();
    for (id, label) in [(collection, "Procedures"), (other, "Unrelated")] {
        store.create_collection(&admin, id, label).await.unwrap();
        store
            .set_collection_grant(
                &admin,
                id,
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
    }
    for (scope, id, text) in [
        (collection, "terms", "A main policy"),
        (collection, "exception", "Exception: Needs signoff"),
        (other, "outside", "Policy exception: Out of scope"),
    ] {
        store
            .publish_knowledge(
                &admin,
                scope,
                0,
                KnowledgeDocument {
                    external_id: id.into(),
                    source_revision: "1".into(),
                    title: id.into(),
                    authority: openemployee_store::KnowledgeUse::Procedure,
                    effective_from: None,
                    effective_until: None,
                    url: None,
                    records: vec![openemployee_store::KnowledgeRecord {
                        locator: "page".into(),
                        text: text.into(),
                    }],
                },
            )
            .await
            .unwrap();
    }
    store
        .configure_research(
            &admin,
            seat,
            ResearchSettings {
                role_digest: settings["role_digest"].as_str().unwrap().into(),
                revision: 0,
                policy: Some(ResearchPolicy {
                    duty: settings["duties"][0]["id"].as_str().unwrap().into(),
                    collections: [collection].into(),
                    deep: false,
                    longer_brief_replies: false,
                    brief_reply_tokens: None,
                    direct_brief_replies: false,
                    guided_brief_replies: false,
                    review_packet_findings: false,
                }),
            },
        )
        .await
        .unwrap();
    let task = store
        .submit(&admin, seat, "Policy", json!({}), "research")
        .await
        .unwrap()
        .id;
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(
        runtime.step(&store, None).await.unwrap(),
        Step::Yielded { task_id: task }
    );
    let store = Store::from_pool(pool.clone()).await.unwrap();
    assert_eq!(
        runtime.step(&store, None).await.unwrap(),
        Step::Yielded { task_id: task }
    );
    store
        .set_collection_grant(&admin, collection, 2, worker, None)
        .await
        .unwrap();
    assert_eq!(
        runtime.step(&store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    assert_eq!(rounds.load(Ordering::SeqCst), 2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM task_knowledge_dependencies WHERE task_id=$1"
        )
        .bind(task)
        .fetch_one(&pool)
        .await
        .unwrap(),
        2
    );
    server.abort();
}
