use super::*;

// Both invoices and both valid quotations reach the model. Swapping the IDs
// between two claims must not pass just because each appears somewhere.
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn invoice_numbers_stay_with_their_own_claim_and_quote(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let admin_token = store.bootstrap("Receipts", "Owner").await.unwrap();
    let admin = store.authenticate(&admin_token).await.unwrap();
    let reader = store.add_employee(&admin, "Reader").await.unwrap();
    let session = store.employee_session(&admin, reader.id).await.unwrap();
    let reviews = Arc::new(AtomicUsize::new(0));
    let observed = reviews.clone();
    let fixture = crate::api::router(store.clone(), None, crate::artifacts::Artifacts(None))
        .route("/answers", post(move |Json(body): Json<Value>| {
            let input: Value = serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            let reply = if let Some(claims) = input.get("claims") {
                observed.fetch_add(1, Ordering::SeqCst);
                assert_eq!(claims.as_array().unwrap().len(), 2);
                assert!(!input.to_string().contains("Private note"));
                json!({"verdicts":[{"number":1,"status":"supported"},{"number":2,"status":"supported"}]})
            } else {
                let rows = input["evidence"].as_array().unwrap();
                assert_eq!(rows.len(), 2);
                let from = |id: &str| {
                    rows.iter().find(|row| row["text"].as_str().unwrap().starts_with(id))
                        .unwrap()["citation"].clone()
                };
                let (paid, waiting) = match input["question"].as_str().unwrap() {
                    "Invoice swap" => ("INV-495 was paid.", "INV-459 is on hold."),
                    "Invoice extra" => ("INV-459 and INV-495 were paid.", "INV-495 is on hold."),
                    "Invoice unknown" => ("INV-459 was paid.", "INV-499 is on hold."),
                    "Invoice comparison" => ("INV-459 was paid.", "INV-495 is on hold."),
                    _ => panic!("unexpected question"),
                };
                json!({"claims":[
                    {"text":paid,"quote":"INV-459 settled","citation":from("INV-459")},
                    {"text":waiting,"quote":"INV-495 awaiting approval","citation":from("INV-495")}
                ]})
            };
            async move { Json(json!({"choices":[{"message":{"content":reply.to_string()}}]})) }
        }));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, fixture).await.unwrap() });
    let profile = store.register_model(&admin, RegisterModel {
        profile: serde_json::from_value(json!({"label":"Receipts","model":"fixture",
            "endpoint":format!("{base}/answers"),"data":{"scope":"all_authorized"},"max_call_micros":10})).unwrap(),
        credential:None,
    }, None).await.unwrap().id;
    let collection = Uuid::new_v4();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send = |path: &str, payload: Value| {
        client
            .post(format!("{base}/api/v1/knowledge/{path}"))
            .bearer_auth(&session)
            .json(&payload)
            .send()
    };
    send("collections", json!({"id":collection,"label":"Invoices"}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    for (id, text) in [
        ("first", "INV-459 settled."),
        ("second", "INV-495 awaiting approval."),
    ] {
        send(
            &format!("collections/{collection}/documents"),
            json!({"expected_revision":0,"document":{
                "external_id":id,"title":"Invoice","source_revision":"1","authority":"record",
                "records":[{"locator":"ledger","text":format!("{text} Private note.")}]
            }}),
        )
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    }
    store.company_budget(&admin, 100).await.unwrap();
    for (question, check) in [
        ("Invoice swap", false),
        ("Invoice swap", true),
        ("Invoice extra", true),
        ("Invoice unknown", true),
        ("Invoice comparison", true),
    ] {
        let response = send(
            "ask",
            json!({"request_id":Uuid::new_v4(),"profile":profile,
            "question":question,"check_support":check,"collection_id":collection}),
        )
        .await
        .unwrap();
        let status = response.status();
        let result: Value = response.json().await.unwrap();
        if question == "Invoice comparison" {
            assert_eq!(status, StatusCode::OK, "{result}");
            assert_eq!(result["claims"][0]["text"], "INV-459 was paid.");
            assert_eq!(result["claims"][1]["quote"], "INV-495 awaiting approval");
            assert_eq!(result["support_checked"], true);
            assert_eq!(reviews.load(Ordering::SeqCst), 1);
        } else {
            assert_eq!(status, StatusCode::CONFLICT, "{question}: {result}");
            assert_eq!(result["error"]["code"], "model_reply_invalid");
            assert!(!result.to_string().contains("INV-"));
            assert!(result.get("insufficient").is_none());
            assert_eq!(reviews.load(Ordering::SeqCst), 0);
        }
    }
    assert_eq!(
        store
            .company_spend(&admin)
            .await
            .unwrap()
            .processing_reservations,
        60
    );
    server.abort();
}
