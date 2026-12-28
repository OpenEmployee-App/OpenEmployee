use super::tests::{billing_suite, fixture_tool};
use super::*;
use axum::{
    Json,
    http::StatusCode,
    routing::{patch, post},
};
use openemployee_domain::{Grant, RolePack};
use openemployee_store::{Correction, FeedbackScope, NewConnection, Revocable, Step};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

// The synthetic role test and the original task deliberately use different
// values. No customer record, observed answer or provider receipt belongs
// in a replay request or reusable guidance.
async fn decide(Json(body): Json<Value>) -> Json<Value> {
    let context: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    let tool = &context["allowed_tools"][0]["grant"];
    let next = if let Some(case) = context["request"]["case"].as_str() {
        assert!(!context.to_string().contains("PRIVATE"));
        if case == "clear" && !tool.is_null() {
            json!({"kind":"propose","effect":{"capability":"fixture.record.put",
                "target":{"connection":FIXTURE_CONNECTION,"resource":"fixture-record"},
                "arguments":{"value":"matched"}}})
        } else {
            json!({"kind":"hold"})
        }
    } else if let Some(receipt) = context["observations"].as_array().unwrap().first() {
        json!({"kind":"outcome","report":"PRIVATE reviewed answer","evidence":[receipt["attempt_id"]]})
    } else {
        json!({"kind":"propose","effect":{"capability":"fixture.record.put",
            "target":{"connection":tool["connection"],"resource":"PRIVATE-id"},
            "arguments":{"value":"PRIVATE answer"}}})
    };
    Json(json!({"choices":[{"message":{"content":next.to_string()}}],
        "usage":{"prompt_tokens":8,"completion_tokens":4,"total_tokens":12}}))
}

struct Learning {
    store: Store,
    admin: Human,
    team: Uuid,
    profile: Uuid,
    seat: Uuid,
    binding: Uuid,
    writes: Arc<AtomicUsize>,
    token: String,
    url: String,
    server: tokio::task::JoinHandle<()>,
}

#[path = "activation.rs"]
mod activation;
#[path = "learning.rs"]
mod desk;

async fn learning(pool: &sqlx::PgPool) -> Learning {
    with_delayed_receipt(pool, None).await
}

#[derive(Default)]
struct ReceiptGate {
    accepted: tokio::sync::Notify,
    reply: tokio::sync::Notify,
    readback_visible: Option<Arc<AtomicBool>>,
}

async fn with_delayed_receipt(pool: &sqlx::PgPool, gate: Option<Arc<ReceiptGate>>) -> Learning {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Learning", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&admin, "Accounts").await.unwrap().id;
    let role: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/billing.json")).unwrap();
    let digest = store.publish_role(&admin, role.clone()).await.unwrap();
    let writes = Arc::new(AtomicUsize::new(0));
    let activity = writes.clone();
    let mut operation = fixture_tool()["operation"].take();
    let readback = gate.as_ref().and_then(|g| g.readback_visible.clone());
    if readback.is_some() {
        operation["verification"] = json!({
            "kind":"readback","path":[{"kind":"resource"}],"pointer":"/value","argument":"value"
        });
    }
    let ledger = writes.clone();
    let app = crate::api::router(store.clone(), None, crate::artifacts::Artifacts(None))
        .route("/model", post(decide))
        .route(
            "/PRIVATE-id",
            patch(move |Json(data): Json<Value>| async move {
                assert_eq!(data["value"], "PRIVATE answer");
                activity.fetch_add(1, Ordering::SeqCst);
                if let Some(gate) = gate {
                    gate.accepted.notify_one();
                    gate.reply.notified().await;
                }
                Json(json!({"receipt":"PRIVATE receipt"}))
            })
            .get(move || async move {
                let visible = readback.is_some_and(|flag| flag.load(Ordering::SeqCst))
                    && ledger.load(Ordering::SeqCst) > 0;
                Json(json!({"value": if visible { "PRIVATE answer" } else { "open" }}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let profile = store
        .register_model(
            &admin,
            serde_json::from_value(json!({"profile":{
                "model":"scripted","label":"Replay","endpoint":format!("{url}/model"),
                "data":{"scope":"all_authorized"},"max_call_micros":0
            }}))
            .unwrap(),
            None,
        )
        .await
        .unwrap()
        .id;
    let connection = store
        .register_connection(
            &admin,
            NewConnection {
                team_id: Some(team),
                label: "Local records".into(),
                provider: "test".into(),
                endpoint: url.clone(),
                credential: None,
                operations: vec![serde_json::from_value(operation).unwrap()],
            },
            None,
        )
        .await
        .unwrap()
        .id;
    let binding = store
        .allow_binding(
            &admin,
            team,
            Grant {
                capability: "fixture.record.put".into(),
                connection,
                resource: "PRIVATE-id".into(),
                include_children: false,
                require_review: true,
                expires_at: None,
                arguments: Default::default(),
            },
        )
        .await
        .unwrap();
    let seat = store
        .deploy(
            &admin,
            serde_json::from_value(json!({
                "team_id":team,"name":"Processor","role":role.role,"digest":digest,
                "mode":"supervised","primary":profile,"bindings":[binding]
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    store.company_budget(&admin, 100).await.unwrap();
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
    let suite = billing_suite(&role, &digest, "matched");
    assert_eq!(
        run(&store, &admin, profile, suite).await.ok().unwrap()["passed"],
        true
    );
    Learning {
        store,
        admin,
        team,
        profile,
        seat,
        binding,
        writes,
        token,
        url,
        server,
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn draft_requires_reviewed_proof_and_rechecks_the_source_on_retry(pool: sqlx::PgPool) {
    let Learning {
        store,
        admin,
        seat,
        profile,
        binding,
        writes,
        token,
        url,
        server,
        ..
    } = learning(&pool).await;
    let task = store
        .submit(
            &admin,
            seat,
            "Sample",
            json!({"request":"PRIVATE request"}),
            "source",
        )
        .await
        .unwrap()
        .id;
    let runtime = Runtime::new(std::time::Duration::from_secs(5)).unwrap();
    assert_eq!(
        runtime.step(&store, None).await.unwrap(),
        Step::AwaitingApproval { task_id: task }
    );
    let proposal = store.detail(&admin, task).await.unwrap().review.unwrap();
    store
        .approve(&admin, proposal.id, &proposal.digest)
        .await
        .unwrap();
    let Step::Verified { attempt_id, .. } = runtime.step(&store, None).await.unwrap() else {
        panic!("expected receipt")
    };
    assert_eq!(
        runtime.step(&store, None).await.unwrap(),
        Step::OutcomeReview { task_id: task }
    );
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let draft = |basis: &Value, duty: &str| {
        client
            .post(format!("{url}/api/v1/tasks/{task}/skills/draft"))
            .bearer_auth(&token)
            .json(&json!({"duty":duty,"basis":basis}))
            .send()
    };
    let receipt = json!({"kind":"receipt","attempt_id":attempt_id});
    assert_eq!(
        draft(&receipt, "match").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let revision = store.detail(&admin, task).await.unwrap().task.revision;
    store
        .verify_outcome(&admin, task, revision, None)
        .await
        .unwrap();
    let (one, two) = tokio::join!(draft(&receipt, "match"), draft(&receipt, "match"));
    let (a, b) = (one.unwrap(), two.unwrap());
    assert_ne!(a.status(), b.status());
    let id: Uuid = serde_json::from_value(
        a.error_for_status().unwrap().json::<Value>().await.unwrap()["id"].clone(),
    )
    .unwrap();
    assert_eq!(
        b.error_for_status().unwrap().json::<Value>().await.unwrap()["id"],
        json!(id)
    );
    let outcome = run_skill(&store, &admin, seat, id, profile)
        .await
        .ok()
        .unwrap();
    assert_eq!(outcome["passed"], true);
    assert_eq!(outcome["activated"], false);
    assert_eq!(outcome["coverage"]["added"], true);
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    let correction = |scope| {
        store.correct(
            &admin,
            task,
            Correction {
                revision,
                scope,
                note: "PRIVATE correction".into(),
            },
        )
    };
    let personal = correction(FeedbackScope::Personal).await.unwrap();
    let feedback = |feedback_id: Uuid| json!({"kind":"feedback","feedback_id":feedback_id});
    assert_eq!(
        draft(&feedback(personal), "match").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let note = correction(FeedbackScope::Task).await.unwrap();
    let advice = draft(&feedback(note), "exception")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let advice_id = serde_json::from_value(advice["id"].clone()).unwrap();
    let result = run_skill(&store, &admin, seat, advice_id, profile)
        .await
        .ok()
        .unwrap();
    assert_eq!(result["coverage"]["added"], false);
    assert_eq!(result["passed"], true);
    let history = store.seat_skills(&admin, seat).await.unwrap();
    assert_eq!(history.len(), 2);
    assert!(
        history
            .iter()
            .all(|s| s.generated && s.replayed && !s.active)
    );
    assert!(!serde_json::to_string(&history).unwrap().contains("PRIVATE"));
    store.revoke_feedback(&admin, note).await.unwrap();
    store
        .revoke(&admin, Revocable::Binding, binding)
        .await
        .unwrap();
    for (basis, duty) in [(&receipt, "match"), (&feedback(note), "exception")] {
        assert_eq!(
            draft(basis, duty).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    assert!(
        store
            .seat_skills(&admin, seat)
            .await
            .unwrap()
            .iter()
            .all(|s| s.method.is_none())
    );
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    server.abort();
}
