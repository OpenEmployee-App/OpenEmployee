use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn unlinked_procedures_reach_the_same_call_and_can_escalate_without_a_receipt(
    pool: sqlx::PgPool,
) {
    // This model is scripted. It can ask for a decision only if both opposing
    // procedures survived retrieval and neither acquired an owner marker.
    let model=Router::new().route("/model",post(|Json(body):Json<Value>|async move {
        let ctx:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        let rows=ctx["knowledge"]["passages"].as_array().unwrap();
        assert_eq!(rows.len(),2);
        assert!(rows.iter().all(|p| p.get("owner_precedence").is_none() && p["authority"]=="procedure"));
        let mut times=rows.iter().map(|p| p["text"].as_str().unwrap()).collect::<Vec<_>>();
        times.sort();
        assert_eq!(times, ["North orchard weighbridge opens at 07:30.", "North orchard weighbridge opens at 09:00."]);
        let response=json!({"kind":"brief","finding":{"decision":"escalate","facts":{"opening":null},
            "citations":[rows[0]["citation"],rows[1]["citation"]]}});
        Json(json!({"choices":[{"message":{"content":response.to_string()}}]}))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });
    let (store, owner, seat) =
        crate::workspace::tests::workspace_fixture(pool, &endpoint, &["document.read"]).await;
    let cfg = store.research_settings(&owner, seat).await.unwrap();
    let principal = serde_json::from_value(cfg["principal_id"].clone()).unwrap();
    let collection = store
        .create_collection(&owner, Uuid::new_v4(), "Orchard schedules")
        .await
        .unwrap();
    store
        .set_collection_grant(
            &owner,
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
            &owner,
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
    let early = evidence(
        &store,
        &owner,
        collection,
        "Orchard operations",
        "North orchard weighbridge opens at 07:30.",
    )
    .await;
    let late = evidence(
        &store,
        &owner,
        collection,
        "APPROVED FINAL orchard notice",
        "North orchard weighbridge opens at 09:00.",
    )
    .await;
    let task=store.submit(&owner,seat,"North orchard weighbridge",json!({
        "research_brief":{"question":"When does the North orchard weighbridge open?", "fields":["opening"],"purpose":{"kind":"draft"}}
    }),"orchard-check").await.unwrap();
    let runtime = crate::execute::Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(
        runtime.step(&store, None).await.unwrap(),
        openemployee_store::Step::Held { task_id: task.id }
    );
    let detail = store.detail(&owner, task.id).await.unwrap();
    assert_eq!(detail.task.state, "waiting");
    assert!(
        detail.receipts.is_empty() && detail.outcome.is_none() && detail.shared_result.is_none()
    );
    let finding = detail.research_brief.unwrap();
    assert_eq!(
        finding.decision,
        openemployee_store::FindingDecision::Escalate
    );
    assert!(finding.facts["opening"].is_null());
    assert_eq!(finding.citations.len(), 2);
    assert!(
        finding.citations.contains(&early.citation_id)
            && finding.citations.contains(&late.citation_id)
    );
    server.abort();
}
