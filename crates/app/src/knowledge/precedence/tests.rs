use super::*;
use crate::api::CredentialKey;
mod disagreements;
mod unresolved;
use axum::Extension;
use openemployee_store::{
    CallOrigin, KnowledgeRecord, KnowledgeUse, ResearchPolicy, ResearchSettings,
    precedence::Passage,
};

async fn evidence(
    store: &Store,
    human: &openemployee_store::Human,
    collection: Uuid,
    name: &str,
    body: &str,
) -> KnowledgeHit {
    store
        .publish_knowledge(
            human,
            collection,
            0,
            KnowledgeDocument {
                title: name.into(),
                external_id: name.into(),
                source_revision: "v1".into(),
                url: None,
                effective_from: None,
                effective_until: None,
                authority: KnowledgeUse::Procedure,
                records: vec![KnowledgeRecord {
                    locator: "Appendix".into(),
                    text: body.into(),
                }],
            },
        )
        .await
        .unwrap();
    store
        .search_knowledge(
            human,
            KnowledgeQuery {
                collection_id: Some(collection),
                query: name.into(),
                limit: Some(1),
            },
        )
        .await
        .unwrap()
        .remove(0)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn owner_choices_reach_workers_hybrid_and_pinned_evidence(pool: sqlx::PgPool) {
    let (store, admin, seat) = crate::workspace::tests::workspace_fixture(
        pool.clone(),
        "http://127.0.0.1:1",
        &["document.read"],
    )
    .await;
    let cfg = store.research_settings(&admin, seat).await.unwrap();
    let principal = serde_json::from_value(cfg["principal_id"].clone()).unwrap();
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Print studio")
        .await
        .unwrap();
    store
        .set_collection_grant(
            &admin,
            collection,
            1,
            principal,
            Some(CollectionGrant {
                principal_id: principal,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    store
        .configure_research(
            &admin,
            seat,
            ResearchSettings {
                revision: 0,
                role_digest: cfg["role_digest"].as_str().unwrap().into(),
                policy: Some(ResearchPolicy {
                    duty: cfg["duties"][0]["id"].as_str().unwrap().into(),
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
    let a = evidence(
        &store,
        &admin,
        collection,
        "CLR-8",
        "The blue press stock requires eight hours to dry.",
    )
    .await;
    let b = evidence(
        &store,
        &admin,
        collection,
        "CLR-9",
        "Drying time? Release the sheets after three hours.",
    )
    .await;
    let input = json!({"knowledge_citations":[b.citation_id],"research_brief":{"question":"When can the print run be released?","fields":["hours"]}});
    let task = store
        .submit(&admin, seat, "Print job", input.clone(), "before")
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let old_plan = store.plan_live(&lease).await.unwrap();
    let profile = old_plan.model.id;
    let old = store
        .record_evidence(&admin, profile, std::slice::from_ref(&a))
        .await
        .unwrap();
    let decision = Attestation {
        id: Uuid::new_v4(),
        generation: 2,
        governing: Passage::from(&a),
        alternative: Passage::from(&b),
    };
    store
        .attest_precedence(&admin, collection, decision.clone())
        .await
        .unwrap();
    assert!(store.knowledge_evidence(&admin, old).await.is_err());
    assert!(
        store
            .start_model_call(profile, CallOrigin::Task(old_plan.reservation))
            .await
            .is_err()
    );
    assert!(store.plan_live(&lease).await.is_err());
    store.hold(&lease, "changed_precedence").await.unwrap();
    assert_eq!(
        store.detail(&admin, task.id).await.unwrap().task.state,
        "waiting"
    );
    store
        .submit(&admin, seat, "Print job", input, "authorized")
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let plan = store.plan_live(&lease).await.unwrap();
    let knowledge = plan.knowledge.as_ref().unwrap();
    let data = knowledge["passages"].as_array().unwrap();
    assert_eq!(data.len(), 2);
    assert_eq!(data[0]["citation"], a.citation_id.to_string());
    assert_eq!(
        data[0]["owner_precedence"],
        json!({"status":"governing","paired_citation":"P2"})
    );
    assert_eq!(
        data[1]["owner_precedence"],
        json!({"status":"superseded","paired_citation":"P1"})
    );
    let draft = openemployee_store::Finding {
        decision: openemployee_store::FindingDecision::Prepare,
        review: None,
        support_review: None,
        facts: [("hours".into(), json!(3))].into(),
        citations: vec![b.citation_id],
        support: Default::default(),
    };
    assert!(matches!(
        store.submit_finding(&lease, draft, &plan).await,
        Err(openemployee_store::Error::Finding(
            openemployee_store::FindingIssue::Governing
        ))
    ));
    assert!(
        store
            .detail(&admin, lease.task_id())
            .await
            .unwrap()
            .research_brief
            .is_none()
    );
    // Seed only an active generation to exercise the post-rerank hydration.
    // The fixtures in hybrid/tests exercise model and vector transport.
    sqlx::query("INSERT INTO knowledge_hybrid_indexes(id,collection_id,created_by,state,configuration,backend_ready)
        VALUES($1,$2,$3,'active',$4,true)")
        .bind(Uuid::new_v4()).bind(collection).bind(admin.id())
        .bind(json!({"backend":{"kind":"pgvector"},"dimensions":3,"embedding_profile":profile}))
        .execute(&pool).await.unwrap();
    let scope = store
        .hybrid_scope(&admin, collection, None, false)
        .await
        .unwrap();
    assert_eq!(
        store
            .order_hybrid_results(&scope, &[b.citation_id], "Drying time", 1)
            .await
            .unwrap(),
        [a.citation_id]
    );
    assert_eq!(
        store
            .order_hybrid_results(&scope, &[b.citation_id, a.citation_id], "CLR-9", 2)
            .await
            .unwrap(),
        [b.citation_id, a.citation_id]
    );
    let canvas = evidence(
        &store,
        &admin,
        collection,
        "CLR-10",
        "Canvas stock uses a separate drying procedure.",
    )
    .await;
    assert_eq!(
        store
            .order_hybrid_results(
                &scope,
                &[b.citation_id, a.citation_id, canvas.citation_id],
                "Drying time",
                2
            )
            .await
            .unwrap(),
        [a.citation_id, canvas.citation_id]
    );
    let current = store
        .resolve_knowledge_hit(&admin, b.citation_id)
        .await
        .unwrap();
    let manifest = store
        .record_evidence(&admin, profile, &[current])
        .await
        .unwrap();
    sqlx::query("UPDATE knowledge_precedence SET valid_until=clock_timestamp()-interval '1 minute' WHERE id=$1")
        .bind(decision.id).execute(&pool).await.unwrap();
    assert!(store.knowledge_evidence(&admin, manifest).await.is_err());
    assert!(
        store
            .start_model_call(profile, CallOrigin::Task(plan.reservation))
            .await
            .is_err()
    );
    assert!(store.plan_live(&lease).await.is_err());
    assert!(
        store
            .resolve_knowledge_hit(&admin, b.citation_id)
            .await
            .unwrap()
            .precedence
            .is_none()
    );
    assert_eq!(
        store
            .precedence_history(&admin, collection, None)
            .await
            .unwrap()[0]
            .end_reason
            .as_deref(),
        Some("expired")
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn employee_follows_owner_attestation_until_the_uncited_peer_is_withdrawn(
    pool: sqlx::PgPool,
) {
    use openemployee_store::RegisterModel;
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Music library", "Librarian").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let reader = store.add_employee(&admin, "Visitor").await.unwrap();
    let session = store.employee_session(&admin, reader.id).await.unwrap();
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Listening room")
        .await
        .unwrap();
    store
        .set_collection_grant(
            &admin,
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
    let a = evidence(
        &store,
        &admin,
        collection,
        "LR-8",
        "Headphones are collected at the desk. Deposit: 15.",
    )
    .await;
    let b = evidence(
        &store,
        &admin,
        collection,
        "LR-19",
        "The lobby has a dispenser for headphones. Deposit: 8.",
    )
    .await;
    let db = store.clone();
    let librarian = admin.clone();
    let alternative = b.object_id;
    let app = crate::knowledge::routes()
        .route(
            "/model",
            post(move |Json(req): Json<Value>| {
                let db = db.clone();
                let librarian = librarian.clone();
                async move {
                    let content = req["messages"][1]["content"].as_str().unwrap();
                    let data: Value = serde_json::from_str(content).unwrap();
                    let reply = if let Some(rows) = data.get("rows") {
                        assert_eq!(rows.as_array().unwrap().len(), 2);
                        assert_eq!(
                            rows[0]["owner_precedence"],
                            json!({"row":1,"status":"superseded","paired_row":2})
                        );
                        assert_eq!(
                            rows[1]["owner_precedence"],
                            json!({"row":2,"status":"governing","paired_row":1})
                        );
                        assert!(!content.contains("decision_id") && !content.contains("binding"));
                        json!({"steps":[{"op":"subtract","args":["v1","v0"]}]})
                    } else if data.get("claims").is_some() {
                        assert_ne!(data["question"], "Use just the old notice");
                        if data["question"] == "What about today?" {
                            db.remove_knowledge(&librarian, collection, alternative, 1)
                                .await
                                .unwrap();
                        }
                        let verdicts = data["claims"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|claim| json!({"number":claim["number"],"status":"supported"}))
                            .collect::<Vec<_>>();
                        json!({"verdicts":verdicts})
                    } else {
                        let rows = data["evidence"].as_array().unwrap();
                        assert_eq!(rows.len(), 2);
                        assert_eq!(
                            rows[0]["owner_precedence"],
                            json!({"status":"governing","paired_citation":"P2"})
                        );
                        assert_eq!(
                            rows[1]["owner_precedence"],
                            json!({"status":"superseded","paired_citation":"P1"})
                        );
                        assert!(!content.contains("decision_id") && !content.contains("binding"));
                        let current =
                            json!({"text":"At the desk","quote":"at the desk","citation":"P1"});
                        let former = json!({"text":"In the lobby","quote":"lobby","citation":"P2"});
                        match data["question"].as_str().unwrap() {
                            "Use just the old notice" => json!({"claims":[former]}),
                            "Compare locations" => json!({"claims":[former,current]}),
                            _ => json!({"claims":[current]}),
                        }
                    };
                    Json(json!({"choices":[{"message":{"content":reply.to_string()}}]}))
                }
            }),
        )
        .layer(Extension(CredentialKey(None)))
        .with_state(store.clone());
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: serde_json::from_value(
                    json!({"label":"Local","model":"stub","endpoint":format!("{base}/model"),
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
    store.company_budget(&admin, 0).await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let api = format!("{base}/api/v1/knowledge");
    let endpoint = format!("{api}/collections/{collection}/precedence");
    let decision = Attestation {
        id: Uuid::new_v4(),
        generation: 2,
        governing: Passage::from(&a),
        alternative: Passage::from(&b),
    };
    assert_eq!(
        client
            .post(&endpoint)
            .bearer_auth(&session)
            .json(&decision)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let confirmed = client
        .post(&endpoint)
        .bearer_auth(&token)
        .json(&decision)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        confirmed.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let exact = format!("{api}/citations/{}/numbers?exact=true", a.citation_id);
    let page: Value = client
        .get(&exact)
        .bearer_auth(&session)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(page["next"].is_null());
    assert_eq!(page["rows"].as_array().unwrap().len(), 1);
    assert_eq!(page["rows"][0]["numbers"][0]["raw"], "15");
    assert_eq!(
        page["rows"][0]["passage"]["citation_id"],
        a.citation_id.to_string()
    );
    assert!(
        client
            .get(format!("{exact}&after=0"))
            .bearer_auth(&session)
            .send()
            .await
            .unwrap()
            .status()
            .is_client_error()
    );
    let calculation = |citations: Vec<Uuid>| {
        client
            .post(format!("{api}/calculations/suggest"))
            .bearer_auth(&session)
            .json(
                &json!({"request_id":Uuid::new_v4(),"profile":profile,"places":2,
                "question":"How much did the deposit change?","citations":citations}),
            )
            .send()
    };
    assert_eq!(
        calculation(vec![b.citation_id]).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM processing_reservations")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    let draft: Value = calculation(vec![b.citation_id, a.citation_id])
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let inputs = &draft["review"]["evidence"];
    assert_eq!(draft["review"]["preview_steps"][0]["display"], "7.00");
    assert!(draft["review"].get("approved_at").is_none());
    assert_eq!(inputs[0]["number"]["raw"], "15");
    assert_eq!(inputs[0]["passage"]["precedence"]["status"], "governing");
    assert_eq!(inputs[1]["number"]["raw"], "8");
    assert_eq!(inputs[1]["passage"]["precedence"]["status"], "superseded");
    let ask = |question: &str, previous: Option<Uuid>| {
        client
            .post(format!("{api}/ask"))
            .bearer_auth(&session)
            .json(
                &json!({"request_id":Uuid::new_v4(),"profile":profile,"question":question,
            "previous":previous,"citations":[b.citation_id],"check_support":true}),
            )
            .send()
    };
    let blocked: Value = ask("Use just the old notice", None)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(blocked["insufficient"], true);
    assert_eq!(blocked["claims"], json!([]));
    assert_eq!(blocked["support_checked"], false);
    assert_eq!(blocked["governing_citation"], json!(a.citation_id));
    assert!(!blocked.to_string().contains("lobby"));
    let comparison: Value = ask("Compare locations", None)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(comparison["support_checked"], true);
    assert_eq!(comparison["claims"][0]["source_status"], "superseded");
    assert_eq!(comparison["claims"][1]["source_status"], "governing");
    assert!(comparison.get("governing_citation").is_none());
    let first: Value = ask("Where do I get headphones?", None)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["claims"][0]["citation"], a.citation_id.to_string());
    assert_eq!(first["claims"][0]["source_status"], "governing");
    assert_eq!(first["support_checked"], true);
    let manifest = serde_json::from_value(first["evidence"].clone()).unwrap();
    assert_eq!(
        ask("What about today?", Some(manifest))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(format!("{api}/evidence/{manifest}"))
            .bearer_auth(&session)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    server.abort();
}
