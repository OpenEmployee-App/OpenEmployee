use super::*;
use crate::execute::Runtime;
use openemployee_store::{CollectionGrant, SeatBudget, Step};
use std::time::Duration;

const QUOTE: &str = "Check lender approval before transit.";

async fn model(Json(body): Json<Value>) -> Json<Value> {
    let text = body["messages"][1]["content"].as_str().unwrap();
    let prompt: Value = serde_json::from_str(text).unwrap();
    assert!(!text.contains("Unrelated"));
    assert!(prompt.get("allowed_tools").is_none());
    assert_eq!(prompt["knowledge"]["searches_remaining"], 0);
    assert_eq!(prompt["knowledge"]["passages"].as_array().unwrap().len(), 1);
    assert_eq!(prompt["knowledge"]["passages"][0]["text"], QUOTE);
    assert_eq!(
        prompt["request"]["research_brief"]["purpose"]["kind"],
        "draft"
    );
    let reply = json!({"kind":"brief","finding":{"decision":"prepare",
        "facts":{"requirement":QUOTE},"support":{"requirement":"P1"},"citations":["P1"]}});
    Json(
        json!({"choices":[{"message":{"content":reply.to_string()}}],
        "usage":{"prompt_tokens":165,"completion_tokens":35}}),
    )
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn procedure_discovery_runs_once_from_owner_opt_in_to_private_draft(pool: sqlx::PgPool) {
    Box::pin(run(pool)).await;
}

async fn run(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Gallery", "Owner").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&owner, "Loans").await.unwrap().id;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let app =
        router(store.clone(), None, crate::artifacts::Artifacts(None)).route("/model", post(model));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let profile = json!({"label":"Local","endpoint":format!("{root}/model"),
        "model":"test","data":{"scope":"all_authorized"},"max_call_micros":12});
    let model = store
        .register_model(
            &owner,
            serde_json::from_value(json!({"profile":profile})).unwrap(),
            None,
        )
        .await
        .unwrap();
    let pack = serde_json::from_value(json!({
        "schema_version":1,"role":"loans","title":"Registrar","mission":"Review transit rules.",
        "duties":[{"id":"transit","description":"Check transit changes.","evidence":["Quote the current requirement."]}],
        "discovery":{"source":"procedure_changes","duty":"transit","cadence_minutes":10,"horizon_minutes":240,"daily_limit":2},
        "capabilities":[]
    })).unwrap();
    let digest = store.publish_role(&owner, pack).await.unwrap();
    let seat = store
        .deploy(
            &owner,
            serde_json::from_value(json!({"team_id":team,
        "name":"Registrar","role":"loans","digest":digest,"mode":"supervised","primary":model.id}))
            .unwrap(),
        )
        .await
        .unwrap();
    store.company_budget(&owner, 24).await.unwrap();
    store
        .seat_budget(
            &owner,
            seat,
            SeatBudget {
                daily_ceiling: 12,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    let worker = store.research_settings(&owner, seat).await.unwrap();
    let worker: Uuid = serde_json::from_value(worker["principal_id"].clone()).unwrap();
    let base = format!("{root}/api/v1");
    let watch = format!("{base}/seats/{seat}/discovery");
    let write = |url: &str, data: Value| client.put(url).bearer_auth(&token).json(&data).send();
    let mut collections = Vec::new();
    for (name, text) in [("Loans", QUOTE), ("Unrelated", "Unrelated change")] {
        let id = store
            .create_collection(&owner, Uuid::new_v4(), name)
            .await
            .unwrap();
        store
            .set_collection_grant(
                &owner,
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
        client
            .post(format!("{base}/knowledge/collections/{id}/documents"))
            .bearer_auth(&token)
            .json(
                &json!({"expected_revision":0,"document":{"external_id":"delivery",
                "source_revision":"v1","authority":"procedure","title":"Review a changed procedure",
                "records":[{"locator":"Terms","text":text}]}}),
            )
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        collections.push(id);
    }
    write(
        &format!("{base}/knowledge/seats/{seat}/research"),
        json!({"revision":0,
        "role_digest":digest,"policy":{"duty":"transit","collections":collections,"deep":true}}),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap();
    let status = || client.get(&watch).bearer_auth(&token).send();
    let original: Value = status()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(original["enabled"], false);
    assert_eq!(original["collections"].as_array().unwrap().len(), 2);
    let executor = Runtime::new(Duration::from_secs(8)).unwrap();
    assert!(matches!(
        executor.step(&store, None).await.unwrap(),
        Step::Idle
    ));
    let opted: Value = write(
        &watch,
        json!({"role_digest":digest,"enabled":true,"collection_id":collections[0]}),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(opted["binding_current"], true);
    let Step::Held { task_id } = executor.step(&store, None).await.unwrap() else {
        panic!("expected review")
    };
    let detail: Value = client
        .get(format!("{base}/tasks/{task_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["task"]["state"], "waiting");
    let started = detail["recent_activity"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["event"] == "task.procedure_watch")
        .unwrap();
    assert_eq!(started.as_object().unwrap().len(), 2);
    assert_eq!(detail["research_brief"]["facts"]["requirement"], QUOTE);
    assert!(!detail.to_string().contains("Unrelated"));
    assert!(matches!(
        executor.step(&store, None).await.unwrap(),
        Step::Idle
    ));
    let usage: (i64,i64,i64) =sqlx::query_as(
        "SELECT input_tokens,output_tokens,(SELECT count(*) FROM proposals) FROM model_calls WHERE status='success'"
    ).fetch_one(&pool).await.unwrap();
    assert_eq!(usage, (165, 35, 0));
    let latest: Value = status().await.unwrap().json().await.unwrap();
    assert_eq!(latest["started_today"], 1);
    server.abort();
}
