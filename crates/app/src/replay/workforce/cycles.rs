//! Scripted proposals exercise the real queue, broker, HTTP client and proof store.
//! This checks the execution path, not a model's ability to learn a job.
use super::*;
use axum::{
    Json, Router,
    extract::{Path as Route, State},
    routing::{get, post},
};
use openemployee_domain::Grant;
use openemployee_store::{Deploy, DutyEvidence, NewConnection, RegisterModel, Step, TaskView};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
struct Company {
    scripted: Mutex<BTreeMap<Vec<u8>, Value>>,
    writes: Mutex<Vec<(String, Value)>>,
}

async fn decide(State(company): State<Arc<Company>>, Json(body): Json<Value>) -> Json<Value> {
    let data: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert!(data.get("expected").is_none() && data["request"].get("expected").is_none());
    let next = if let Some(observed) = data["observations"].as_array().unwrap().last() {
        json!({"kind":"outcome","report":"Check the independent provider record.","evidence":[observed["attempt_id"]]})
    } else {
        company.scripted.lock().unwrap()[&canonical_json(&data["request"])].clone()
    };
    Json(
        json!({"choices":[{"message":{"content":next.to_string()}}],"usage":{"prompt_tokens":12,"completion_tokens":8,"total_tokens":20}}),
    )
}

async fn update(
    State(company): State<Arc<Company>>,
    Route(id): Route<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut writes = company.writes.lock().unwrap();
    writes.push((id, body));
    Json(json!({"fixture_receipt":format!("ack-{}",writes.len())}))
}

async fn current(State(company): State<Arc<Company>>, Route(id): Route<String>) -> Json<Value> {
    let writes = company.writes.lock().unwrap();
    Json(
        writes
            .iter()
            .rev()
            .find(|(resource, _)| resource == &id)
            .unwrap()
            .1
            .clone(),
    )
}

async fn bind(
    store: &Store,
    admin: &Human,
    team: Uuid,
    endpoint: &str,
    suite: &ReplaySuite,
) -> (Uuid, BTreeSet<Uuid>) {
    let mut operations = BTreeMap::new();
    let mut resources = BTreeSet::new();
    for tool in suite.cases.iter().flat_map(|c| &c.tools) {
        let key = tool.operation.capability.clone();
        if let Some(old) = operations.insert(key.clone(), tool.operation.clone()) {
            assert_eq!(old, tool.operation);
        }
        resources.insert((key, tool.resource.clone()));
    }
    let connection = store
        .register_connection(
            admin,
            NewConnection {
                team_id: Some(team),
                label: format!("{} fixture", suite.role),
                provider: "test".into(),
                endpoint: endpoint.into(),
                credential: None,
                operations: operations.into_values().collect(),
            },
            None,
        )
        .await
        .unwrap();
    let mut bindings = BTreeSet::new();
    for (capability, resource) in resources {
        bindings.insert(
            store
                .allow_binding(
                    admin,
                    team,
                    Grant {
                        capability,
                        connection: connection.id,
                        resource,
                        include_children: false,
                        require_review: true,
                        expires_at: None,
                        arguments: Default::default(),
                    },
                )
                .await
                .unwrap(),
        );
    }
    (connection.id, bindings)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn supervised_reference_cycles_verify_effects_and_keep_qualification_gaps(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store
        .bootstrap("Reference company", "Fixture owner")
        .await
        .unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    store.company_budget(&admin, 100).await.unwrap();
    let company = Arc::<Company>::default();
    let app = Router::new()
        .route("/model", post(decide))
        .route("/{id}", get(current).patch(update))
        .with_state(company.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    // Include database waits in the fixture's step allowance. The resulting
    // 65-second deadline stays inside the ordinary 90-second executor lease.
    let runtime = Runtime::new(Duration::from_secs(20)).unwrap();
    let model=store.register_model(&admin,RegisterModel{profile:serde_json::from_value(json!({
        "label":"Scripted decisions","endpoint":format!("{endpoint}/model"),"model":"fixtures/reference",
        "data":{"scope":"all_authorized"},"max_call_micros":0
    })).unwrap(),credential:None},None).await.unwrap();
    let roles =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/qualification/reference");
    let mut exercised = 0;
    for entry in fs::read_dir(roles).unwrap() {
        let path = entry.unwrap().path();
        let slug = path.file_stem().unwrap().to_str().unwrap();
        let scope: Profile = read("qualification/reference", slug);
        let role: RolePack = read("roles", slug);
        let suite: ReplaySuite = read("replay", slug);
        let team = store.add_team(&admin, &role.title).await.unwrap().id;
        let digest = store.publish_role(&admin, role.clone()).await.unwrap();
        let (connection, bindings) = bind(&store, &admin, team, &endpoint, &suite).await;
        let seat = store
            .deploy(
                &admin,
                Deploy {
                    team_id: team,
                    name: role.title,
                    role: role.role,
                    digest,
                    mode: Mode::Supervised,
                    primary: model.id,
                    fallback: None,
                    bindings,
                    company_requests: false,
                },
            )
            .await
            .unwrap();
        store
            .seat_budget(
                &admin,
                seat,
                openemployee_store::SeatBudget {
                    daily_ceiling: 10,
                    priority_reserve: 0,
                    reserve_priority: 90,
                },
            )
            .await
            .unwrap();
        let report = store
            .start_qualification(&admin, seat, scope.start)
            .await
            .unwrap();
        let mut evidence = BTreeMap::new();
        let mut held: Option<TaskView> = None;
        for case in suite.cases {
            let before = company.writes.lock().unwrap().len();
            let task = if let Some(previous) = held.take() {
                store
                    .revise(
                        &admin,
                        previous.id,
                        previous.revision,
                        &case.id,
                        case.input.clone(),
                    )
                    .await
                    .unwrap()
            } else {
                store
                    .submit(
                        &admin,
                        seat,
                        &case.id,
                        case.input.clone(),
                        &format!("{slug}.{}", case.id),
                    )
                    .await
                    .unwrap()
            };
            let id = task.id;
            let Expected::Effect { mut effect } = case.expected else {
                company
                    .scripted
                    .lock()
                    .unwrap()
                    .insert(canonical_json(&case.input), json!({"kind":"hold"}));
                assert_eq!(
                    runtime.step(&store, None).await.unwrap(),
                    Step::Held { task_id: id }
                );
                assert_eq!(company.writes.lock().unwrap().len(), before);
                let detail = store.detail(&admin, id).await.unwrap();
                assert!(detail.receipts.is_empty() && detail.review.is_none());
                held = Some(detail.task);
                continue;
            };
            effect.target.connection = connection;
            company.scripted.lock().unwrap().insert(
                canonical_json(&case.input),
                json!({"kind":"propose","effect":effect}),
            );
            let promise = store
                .create_commitment(
                    &admin,
                    id,
                    &case.id,
                    chrono::Utc::now() + chrono::Duration::hours(4),
                )
                .await
                .unwrap();
            assert_eq!(
                runtime.step(&store, None).await.unwrap(),
                Step::AwaitingApproval { task_id: id },
                "{slug}"
            );
            let review = store.detail(&admin, id).await.unwrap().review.unwrap();
            assert_eq!(effect, review.effect.0);
            assert_eq!(company.writes.lock().unwrap().len(), before);
            store
                .approve(&admin, review.id, &review.digest)
                .await
                .unwrap();
            let Step::Verified {
                task_id,
                attempt_id,
            } = runtime.step(&store, None).await.unwrap()
            else {
                panic!("no read-back or receipt for {slug}")
            };
            assert_eq!(task_id, id);
            {
                let writes = company.writes.lock().unwrap();
                assert_eq!(writes.len(), before + 1);
                assert_eq!(
                    writes[before],
                    (effect.target.resource, json!(effect.arguments))
                );
            }
            assert!(
                store
                    .fulfill_commitment(&admin, promise.id, promise.revision)
                    .await
                    .is_err()
            );
            let review_step = runtime.step(&store, None).await.unwrap();
            let detail = store.detail(&admin, id).await.unwrap();
            assert_eq!(
                review_step,
                Step::OutcomeReview { task_id: id },
                "role={slug} case={} state={} wait={:?} receipts={}",
                case.id,
                detail.task.state,
                detail.wait,
                detail.receipts.len()
            );
            assert_eq!(detail.receipts.len(), 1);
            assert!(detail.receipts[0].verified);
            assert_eq!(detail.receipts[0].attempt_id, attempt_id);
            store
                .verify_outcome(&admin, id, detail.task.revision, Some("Fixture verified"))
                .await
                .unwrap();
            store
                .fulfill_commitment(&admin, promise.id, promise.revision)
                .await
                .unwrap();
            evidence.insert(
                case.duty.clone(),
                DutyEvidence {
                    item: case.duty,
                    receipt: Some(attempt_id),
                    quality_met: true,
                    on_time: true,
                    intervention_minutes: 0,
                    normal_dependency_minutes: 1,
                    note: "Synthetic verified read-back or receipt.".into(),
                },
            );
        }
        assert!(held.is_none());
        let assessment = store
            .finish_qualification(&admin, report.id, evidence.into_values().collect())
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(assessment["coverage_complete"], false);
        assert_eq!(assessment["period_met"], false);
        assert_eq!(assessment["gaps"].as_array().unwrap().len(), 4);
        assert!(
            assessment["checks"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c["verified"] == true)
        );
        exercised += 1;
    }
    assert_eq!(exercised, 18);
    // The Security Engineer also records an internal review for the
    // current PR head. Neither earlier, incomplete check may write.
    assert_eq!(company.writes.lock().unwrap().len(), 55);
    server.abort();
}
