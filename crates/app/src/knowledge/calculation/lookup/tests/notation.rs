use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn exact_numbers_keep_complete_narrative_tokens_at_sentence_boundaries(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Narrative", "Owner").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let collection = store
        .create_collection(&owner, Uuid::new_v4(), "Reports")
        .await
        .unwrap();
    let doc = store
        .publish_knowledge(
            &owner,
            collection,
            0,
            KnowledgeDocument {
                title: "Report".into(),
                external_id: "report".into(),
                source_revision: "1".into(),
                authority: KnowledgeUse::Record,
                url: None,
                effective_from: None,
                effective_until: None,
                records: vec![KnowledgeRecord {
                    locator: "Narrative".into(),
                    text: "Duty: 5.5. The next duty is 18.6 percent. Loss: $ -4.8 ( 4.8 ).".into(),
                }],
            },
        )
        .await
        .unwrap();
    let citation: Uuid = sqlx::query_scalar(
        "SELECT id FROM knowledge_passages WHERE object_id=$1 ORDER BY ordinal LIMIT 1",
    )
    .bind(doc.object_id)
    .fetch_one(store.postgres())
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}/api/v1/knowledge", listener.local_addr().unwrap());
    let app = crate::knowledge::routes().with_state(store);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let values: Value = client
        .get(format!("{api}/citations/{citation}/numbers?exact=true"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let rows = &values["rows"][0];
    assert_eq!(rows["incomplete"], true);
    assert_eq!(
        rows["numbers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|number| number["raw"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["5.5", "18.6", "-4.8"]
    );
    assert_eq!(
        rows["numbers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|number| number["offset"].as_u64().unwrap() as usize)
            .collect::<Vec<_>>(),
        [
            "Duty: 5.5. The next duty is 18.6 percent. Loss: $ -4.8 ( 4.8 )."
                .find("5.5")
                .unwrap(),
            "Duty: 5.5. The next duty is 18.6 percent. Loss: $ -4.8 ( 4.8 )."
                .find("18.6")
                .unwrap(),
            "Duty: 5.5. The next duty is 18.6 percent. Loss: $ -4.8 ( 4.8 )."
                .find("-4.8")
                .unwrap()
        ]
    );
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn ambiguous_amounts_need_source_correction_before_calculation(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Supplies", "Buyer").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let collection = store
        .create_collection(&owner, Uuid::new_v4(), "Purchases")
        .await
        .unwrap();
    let publish = async |revision: i64, prior: &str, end: &str| {
        let rows = [
            "A: Item\tB: Unit\tC: 2025-02\tD: 2025-01".to_owned(),
            format!("A: Café filters\tB: EUR\tC: {end}\tD: {prior}"),
            "A: Café filters\tB: USD\tC: 1,125.00\tD: 0.125".to_owned(),
        ];
        let doc = KnowledgeDocument {
            title: "Unit costs".into(),
            external_id: "FILTERS".into(),
            source_revision: format!("r{revision}"),
            authority: KnowledgeUse::Record,
            url: None,
            effective_from: None,
            effective_until: None,
            records: rows
                .into_iter()
                .enumerate()
                .map(|(n, text)| KnowledgeRecord {
                    locator: format!("Row {} / A:D", n + 1),
                    text,
                })
                .collect(),
        };
        store
            .publish_knowledge(&owner, collection, revision - 1, doc)
            .await
            .unwrap();
        store
            .search_knowledge(
                &owner,
                KnowledgeQuery {
                    query: "EUR".into(),
                    collection_id: Some(collection),
                    limit: Some(1),
                },
            )
            .await
            .unwrap()
            .remove(0)
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}/api/v1/knowledge", listener.local_addr().unwrap());
    let app = crate::knowledge::routes().with_state(store.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let ask = |id: Uuid| {
        client
            .post(format!("{api}/calculations/table"))
            .bearer_auth(&token)
            .json(
                &json!({"citation_id":id,"request_id":Uuid::new_v4(),"places":3,
            "question":"How did Café filters in EUR change from 2025-01 to 2025-02?"}),
            )
            .send()
    };
    let invalid = [
        ("0,125", "0,125"),
        ("-$ 12", "12"),
        ("- EUR € 12", "12"),
        ("12 . 75", "75"),
        ("12,\u{202f}500", "12"),
        ("$12%", "$12%"),
    ];
    for (revision, (malformed, suffix)) in invalid.into_iter().enumerate() {
        let row = publish(revision as i64 + 1, malformed, "0.275").await;
        let rejected = ask(row.citation_id).await.unwrap();
        assert_eq!(
            rejected.status(),
            StatusCode::BAD_REQUEST,
            "unexpected review: {}",
            rejected.text().await.unwrap()
        );
        let values: Value = client
            .get(format!(
                "{api}/citations/{}/numbers?exact=true",
                row.citation_id
            ))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let shown = &values["rows"][0];
        assert_eq!(shown["incomplete"], true);
        assert_eq!(shown["numbers"].as_array().unwrap().len(), 1);
        assert_eq!(shown["numbers"][0]["raw"], "0.275");
        let position = row.excerpt.rfind(suffix).unwrap();
        let input = json!({
            "request_id":Uuid::new_v4(),
            "specification":{
                "inputs":[{"citation_id":row.citation_id,"offset":position}],
                "formula":{"steps":[{"operator":"sum","arguments":[{"input":0}]}],"places":3}
            }
        });
        let manual = client
            .post(format!("{api}/calculations"))
            .bearer_auth(&token)
            .json(&input)
            .send()
            .await
            .unwrap();
        assert_eq!(manual.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM knowledge_calculations")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    let revision = invalid.len() as i64 + 1;
    let row = publish(revision, "0.125", "0.275").await;
    let review = async |id| {
        ask(id)
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let draft = review(row.citation_id).await;
    assert_eq!(draft["cells"], json!({"0":"C2","1":"D2"}));
    assert_eq!(draft["columns"]["1"]["text"], "2025-01");
    assert_eq!(draft["evidence"][1]["number"]["raw"], "0.125");
    assert_eq!(
        draft["evidence"][1]["number"]["offset"],
        row.excerpt.find("0.125").unwrap()
    );
    let result = &draft["preview_steps"][0];
    assert_eq!(result["numerator"], "3");
    assert_eq!(result["denominator"], "20");
    assert_eq!(result["display"], "0.150");
    let url = |r: &Value| format!("{api}/calculations/{}", r["id"].as_str().unwrap());
    let approve = |r: &Value| {
        client
            .post(format!("{}/approve", url(r)))
            .bearer_auth(&token)
            .json(&json!({"digest":r["digest"]}))
            .send()
    };
    let receipt: Value = approve(&draft)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let reopen = || client.get(url(&draft)).bearer_auth(&token).send();
    assert_eq!(
        reopen().await.unwrap().json::<Value>().await.unwrap(),
        receipt
    );
    let held = review(row.citation_id).await;
    let next = publish(revision + 1, "0.125", "(0.275)").await;
    assert_eq!(reopen().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(
        approve(&held).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let corrected = review(next.citation_id).await;
    assert_eq!(corrected["preview_steps"][0]["display"], "-0.400");
    assert_eq!(corrected["evidence"][0]["number"]["raw"], "(0.275)");
    server.abort();
}
