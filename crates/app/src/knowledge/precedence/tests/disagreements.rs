use super::*;
use openemployee_store::RegisterModel;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn one_sided_employee_answers_cannot_settle_unlinked_procedures(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let owner_token = store.bootstrap("Publisher", "Owner").await.unwrap();
    let owner = store.authenticate(&owner_token).await.unwrap();
    let reader = store.add_employee(&owner, "Courier").await.unwrap();
    let session = store.employee_session(&owner, reader.id).await.unwrap();
    let collection = store
        .create_collection(&owner, Uuid::new_v4(), "Dispatch")
        .await
        .unwrap();
    store
        .set_collection_grant(
            &owner,
            collection,
            1,
            reader.id,
            Some(CollectionGrant {
                principal_id: reader.id,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    let publish = async |id: &str, hall: &str, desk: &str, authority, split| {
        let mut records = vec![KnowledgeRecord {
            locator: "Day shift".into(),
            text: format!("Hall: {hall}\nDeliver to: {desk}\nContact: coordinator"),
        }];
        if split {
            records.push(KnowledgeRecord {
                locator: "Day shift".into(),
                text: "Correction follows.".into(),
            });
        }
        let row = store
            .publish_knowledge(
                &owner,
                collection,
                0,
                KnowledgeDocument {
                    title: "Package routing".into(),
                    external_id: id.into(),
                    source_revision: "v1".into(),
                    authority,
                    url: None,
                    effective_from: None,
                    effective_until: None,
                    records,
                },
            )
            .await
            .unwrap();
        sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM knowledge_passages WHERE object_id=$1 ORDER BY ordinal LIMIT 1",
        )
        .bind(row.object_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let a = publish("office", "Eagle", "Maple", KnowledgeUse::Procedure, false).await;
    let b = publish("dispatch", "Eagle", "Cedar", KnowledgeUse::Procedure, false).await;
    let copy = publish("repeat", "Eagle", "Maple", KnowledgeUse::Procedure, false).await;
    let other = publish("orchard", "Finch", "Ash", KnowledgeUse::Procedure, false).await;
    let proposal = publish("proposal", "Eagle", "Oak", KnowledgeUse::Reference, false).await;
    let split = publish("extract", "Eagle", "Willow", KnowledgeUse::Procedure, true).await;
    let reviews = Arc::new(AtomicUsize::new(0));
    let observed = reviews.clone();
    let app = crate::knowledge::routes()
        .route(
            "/model",
            post(move |Json(body): Json<Value>| {
                let input: Value =
                    serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
                let result = if let Some(claims) = input["claims"].as_array() {
                    observed.fetch_add(1, Ordering::SeqCst);
                    let checks = claims
                        .iter()
                        .map(|c| json!({"number":c["number"],"status":"supported"}))
                        .collect::<Vec<_>>();
                    json!({"verdicts":checks})
                } else {
                    let rows = input["evidence"].as_array().unwrap();
                    let claim = |desk: &str, quote: &str| {
                        let row = rows
                            .iter()
                            .find(|r| r["text"].as_str().unwrap().contains(desk))
                            .unwrap();
                        json!({"citation":row["citation"], "quote":quote, "text":quote})
                    };
                    let maple = claim("Maple", "Deliver to: Maple");
                    let claims = match input["question"].as_str().unwrap() {
                        "Show both instructions" => vec![maple, claim("Cedar", "Cedar")],
                        "Request and hall" => vec![maple, claim("Cedar", "Hall: Eagle")],
                        "Old destination and current hall" => vec![
                            claim("Cedar", "Deliver to: Cedar"),
                            claim("Maple", "Hall: Eagle"),
                        ],
                        "Which hall?" => vec![claim("Maple", "Hall: Eagle")],
                        _ => vec![maple],
                    };
                    json!({"claims":claims})
                };
                async move { Json(json!({"choices":[{"message":{"content":result.to_string()}}]})) }
            }),
        )
        .layer(Extension(CredentialKey(None)))
        .with_state(store.clone());
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let profile = store
        .register_model(
            &owner,
            RegisterModel {
                profile: serde_json::from_value(
                    json!({"label":"Answers","model":"scripted","endpoint":format!("{base}/model"),
            "data":{"scope":"all_authorized"},"max_call_micros":0}),
                )
                .unwrap(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    store.company_budget(&owner, 0).await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let ask = async |question: &str, ids: &[Uuid], check: bool| {
        client.post(format!("{base}/api/v1/knowledge/ask")).bearer_auth(&session).json(&json!({
            "request_id":Uuid::new_v4(),"profile":profile,"question":question,"check_support":check,
            "citations":ids,"collection_id":collection
        })).send().await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap()
    };
    for (q, ids, checked) in [
        ("Where should I deliver?", [a, b], false),
        ("Where should I deliver?", [b, a], true),
        ("Request and hall", [a, b], true),
    ] {
        let result = ask(q, &ids, checked).await;
        assert_eq!(result["claims"], json!([]), "{result}");
        assert_eq!(result["conflicting_citations"], json!([a, b]));
        assert_eq!(result["insufficient"], true);
        assert_eq!(result["support_checked"], false);
        assert!(!result.to_string().contains("Maple") && !result.to_string().contains("Cedar"));
        assert_eq!(reviews.load(Ordering::SeqCst), 0);
    }
    for (question, ids, count) in [
        ("Which hall?", vec![a, b], 1),
        ("Show both instructions", vec![a, b, copy], 2),
        ("Check route", vec![a, other, proposal, split], 1),
        ("Check just one", vec![a], 1),
    ] {
        let result = ask(question, &ids, true).await;
        assert_eq!(
            result["claims"].as_array().unwrap().len(),
            count,
            "{result}"
        );
        assert!(result.get("conflicting_citations").is_none());
    }
    assert_eq!(reviews.load(Ordering::SeqCst), 4);
    let selected = store.resolve_knowledge_hit(&owner, a).await.unwrap();
    let old = store.resolve_knowledge_hit(&owner, b).await.unwrap();
    store
        .attest_precedence(
            &owner,
            collection,
            Attestation {
                id: Uuid::new_v4(),
                generation: selected.generation,
                governing: Passage::from(&selected),
                alternative: Passage::from(&old),
            },
        )
        .await
        .unwrap();
    let resolved = ask("Check route", &[b], true).await;
    assert_eq!(resolved["claims"][0]["source_status"], "governing");
    assert_eq!(reviews.load(Ordering::SeqCst), 5);
    for check in [false, true] {
        let blocked = ask("Old destination and current hall", &[b], check).await;
        assert_eq!(blocked["governing_citation"], json!(a), "{blocked}");
        assert_eq!(blocked["claims"], json!([]));
        assert_eq!(blocked["insufficient"], true);
        assert_eq!(blocked["support_checked"], false);
        assert!(blocked.get("conflicting_citations").is_none());
        assert_eq!(reviews.load(Ordering::SeqCst), 5);
    }
    for question in ["Show both instructions", "Request and hall"] {
        let comparison = ask(question, &[b], true).await;
        assert_eq!(comparison["claims"][0]["source_status"], "governing");
        assert_eq!(comparison["claims"][1]["source_status"], "superseded");
        assert!(comparison.get("governing_citation").is_none());
        assert!(comparison.get("conflicting_citations").is_none());
    }
    assert_eq!(reviews.load(Ordering::SeqCst), 7);
    let c = publish("safety", "Eagle", "Elm", KnowledgeUse::Procedure, false).await;
    let third = ask("Check route", &[a, c], true).await;
    assert_eq!(third["conflicting_citations"], json!([a, c]));
    assert_eq!(reviews.load(Ordering::SeqCst), 7);
    server.abort();
}
