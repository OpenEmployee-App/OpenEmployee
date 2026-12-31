//! Drive the real worker, grant checks, GitHub REST/GraphQL proof and human
//! outcome review against loopback providers, not a simulated task transition.
use super::*;
use openemployee_domain::{
    Target, canonical_json, sha256,
    swarm::{SwarmEvaluation, SwarmEvidence, SwarmNodeKind, SwarmPlan, SwarmStatus, SwarmTopology},
};

pub(in crate::execute::jobs::tests) async fn model(Json(body): Json<Value>) -> Json<Value> {
    let parsed = body["messages"][1]["content"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
    let Some(plan) = parsed.filter(|p| p["request"]["swarm_node"].is_string()) else {
        return fixture_model(Json(body)).await;
    };
    assert!(!plan.to_string().contains(TOKEN));
    assert!(!plan.to_string().contains("private-parent-note"));
    let tools = plan["allowed_tools"].as_array().unwrap();
    assert_eq!(
        tools.len(),
        1,
        "only the assigned pull must reach the model"
    );
    let grant = &tools[0]["grant"];
    assert_eq!(grant["capability"], "development.change.read");
    assert_eq!(grant["resource"], "17");
    assert_eq!(grant["include_children"], false);
    let observations = plan["observations"].as_array().unwrap();
    let result = if let Some(item) = observations.first() {
        assert_eq!(item["evidence"]["head"], HEAD);
        json!({"kind":"outcome","report":"Reviewed the current pull against its configured workflow",
            "evidence":[item["attempt_id"]]})
    } else {
        json!({"kind":"propose","effect":{"capability":"development.change.read",
            "target":{"connection":grant["connection"],"resource":"17"},"arguments":{}}})
    };
    Json(
        json!({"choices":[{"message":{"content":result.to_string()}}],
        "usage":{"prompt_tokens":240,"completion_tokens":50}}),
    )
}

async fn review_cycle(pool: sqlx::PgPool, topology: SwarmTopology) {
    let (run, state) = setup(pool.clone(), 1).await;
    let (store, admin) = (&run.store, &run.admin);
    let (seat, team, primary, digest): (Uuid, Uuid, Uuid, String) = sqlx::query_as(
        "SELECT s.id,s.team_id,s.primary_model,s.role_digest FROM seats s JOIN tasks t ON t.seat_id=s.id WHERE t.id=$1")
        .bind(run.task).fetch_one(&pool).await.unwrap();
    // Park the parent assignment while its specialists work.
    sqlx::query("UPDATE tasks SET state='waiting',input=jsonb_build_object('request','private-parent-note') WHERE id=$1")
        .bind(run.task).execute(&pool).await.unwrap();
    let manager = store.add_employee(admin, "Review owner").await.unwrap();
    store
        .add_membership(admin, manager.id, team, "owner")
        .await
        .unwrap();
    let owner = store
        .authenticate(&store.employee_session(admin, manager.id).await.unwrap())
        .await
        .unwrap();
    let binding: Uuid = sqlx::query_scalar("SELECT binding_id FROM grants WHERE seat_id=$1 AND grant_spec->>'capability'='development.change.read'")
        .bind(seat).fetch_one(&pool).await.unwrap();
    let extra = store
        .allow_binding(
            admin,
            team,
            Grant {
                capability: "development.change.read".into(),
                connection: run.connection,
                resource: "18".into(),
                include_children: false,
                require_review: false,
                expires_at: None,
                arguments: Default::default(),
            },
        )
        .await
        .unwrap();
    let mut plan: SwarmPlan = serde_json::from_str(include_str!(
        "../../../../../../../fixtures/swarms/security-review.json"
    ))
    .unwrap();
    plan.topology = topology;
    plan.parent_seat = seat;
    plan.task_id = Some(run.task);
    plan.objective = format!("Compare review and workflow evidence for {REPO} pull 17 at {HEAD}");
    plan.policy.allowed_models = vec!["fixture".into()];
    for node in plan.nodes.iter_mut().take(2) {
        let child = store
            .deploy(
                admin,
                Deploy {
                    team_id: team,
                    name: node.title.clone(),
                    role: "software-developer".into(),
                    digest: digest.clone(),
                    mode: Mode::Supervised,
                    primary,
                    fallback: None,
                    bindings: [binding, extra].into(),
                    company_requests: false,
                },
            )
            .await
            .unwrap();
        store
            .seat_budget(
                admin,
                child,
                SeatBudget {
                    daily_ceiling: 0,
                    priority_reserve: 0,
                    reserve_priority: 80,
                },
            )
            .await
            .unwrap();
        node.seat_id = Some(child);
        node.targets = vec![Target {
            connection: run.connection,
            resource: "17".into(),
        }];
    }
    if topology == SwarmTopology::Dag {
        let mut gate = plan.nodes[2].clone();
        gate.id = "compare".into();
        gate.title = "Compare both independent receipts".into();
        gate.kind = SwarmNodeKind::Evaluator;
        plan.nodes[2].depends_on = vec![gate.id.clone()];
        plan.nodes.insert(2, gate);
        plan.budget.max_children += 1;
    }
    store.create_swarm_plan(&owner, plan.clone()).await.unwrap();
    let id = store
        .start_swarm_revision(&owner, plan.id, Some(&plan.digest()))
        .await
        .unwrap()
        .id;
    store.schedule_swarm(&owner, id).await.unwrap();
    store.schedule_swarm(&owner, id).await.unwrap();
    let first = store.swarm_snapshot(&owner, id).await.unwrap();
    assert_eq!(
        first.children.len(),
        if topology == SwarmTopology::Sequential {
            1
        } else {
            2
        }
    );
    let mut bound = std::collections::HashSet::new();
    let mut readbacks = std::collections::BTreeMap::new();
    let mut accepted = std::collections::HashSet::new();
    for _ in 0..16 {
        let snap = store.swarm_snapshot(&owner, id).await.unwrap();
        if snap.run.status == SwarmStatus::Completed {
            break;
        }
        for c in snap.children.iter().filter(|c| c.state == "running") {
            let node = plan.nodes.iter().find(|n| n.id == c.node_id).unwrap();
            if let Some(task) = c.task_id {
                if bound.insert(task) {
                    let settings: BindDelivery = serde_json::from_value(
                        json!({"revision":1,"policy":policy(run.connection)}),
                    )
                    .unwrap();
                    store.bind_delivery(admin, task, settings).await.unwrap();
                }
            } else {
                assert_eq!(readbacks.len(), 2);
                let decision = SwarmEvaluation {
                    id: Uuid::new_v4(),
                    run_id: id,
                    node_id: Some(c.node_id.clone()),
                    evaluator: "independent".into(),
                    status: "passed".into(),
                    independent: true,
                    details_digest: sha256(&canonical_json(&json!(readbacks))),
                };
                assert!(
                    store
                        .record_swarm_evaluation_for(&owner, decision.clone(), Some(c.execution_id))
                        .await
                        .is_err()
                );
                store
                    .record_swarm_evaluation_for(admin, decision, Some(c.execution_id))
                    .await
                    .unwrap();
                accepted.insert(c.node_id.clone());
            }
            if !accepted.contains(&c.node_id) {
                continue;
            }
            for kind in &node.required_evidence {
                let evidence = SwarmEvidence {
                    id: Uuid::new_v4(),
                    run_id: id,
                    node_id: c.node_id.clone(),
                    kind: kind.clone(),
                    digest: sha256(&canonical_json(&json!({"kind":kind,"receipts":readbacks}))),
                    source_revision: Some(HEAD.into()),
                    artifact_id: None,
                    verified: true,
                };
                store
                    .record_swarm_evidence_for(admin, evidence, Some(c.execution_id))
                    .await
                    .unwrap();
            }
        }
        store.schedule_swarm(&owner, id).await.unwrap();
        let current = store.swarm_snapshot(&owner, id).await.unwrap();
        if current.children.len() != snap.children.len()
            || current.run.status == SwarmStatus::Completed
        {
            continue;
        }
        match run.step().await {
            Step::Verified {
                task_id,
                attempt_id,
            } => {
                let item = store.detail(admin, task_id).await.unwrap();
                let receipt = item
                    .receipts
                    .iter()
                    .find(|r| r.attempt_id == attempt_id)
                    .unwrap();
                let proof = &receipt.evidence;
                assert_eq!(proof["head"], HEAD);
                assert_eq!(proof["review"]["approvals"], 1);
                assert_eq!(proof["ci"]["passed"], true);
                assert_eq!(proof["merged"]["revision"], MERGE);
                assert!(readbacks.insert(task_id, proof.clone()).is_none());
            }
            Step::OutcomeReview { task_id } => {
                let task = store.detail(admin, task_id).await.unwrap().task;
                assert!(readbacks.contains_key(&task_id));
                store
                    .verify_outcome(admin, task_id, task.revision, Some("Verified pull review"))
                    .await
                    .unwrap();
                let c = snap
                    .children
                    .iter()
                    .find(|c| c.task_id == Some(task_id))
                    .unwrap();
                accepted.insert(c.node_id.clone());
            }
            Step::Held { task_id } => {
                let events: Vec<(String, Option<String>)> = sqlx::query_as(
                    "SELECT event,detail->>'reason' FROM history WHERE task_id=$1 ORDER BY seq",
                )
                .bind(task_id)
                .fetch_all(&pool)
                .await
                .unwrap();
                panic!("held review step: {events:?}");
            }
            step => panic!("unexpected review step: {step:?}"),
        }
    }
    let restarted = Store::from_pool(pool).await.unwrap();
    let last = restarted.swarm_snapshot(&owner, id).await.unwrap();
    assert_eq!(last.run.status, SwarmStatus::Completed);
    assert_eq!(last.run.active_children, 0);
    assert_eq!(last.children.len(), plan.nodes.len());
    assert_eq!(last.evaluations.len(), plan.nodes.len() - 2);
    assert_eq!(
        last.evidence.len(),
        plan.nodes
            .iter()
            .map(|n| n.required_evidence.len())
            .sum::<usize>()
    );
    let usage = restarted.swarm_control(&owner, id).await.unwrap();
    assert_eq!(usage["usage"]["tool_calls"], 2);
    assert_eq!(usage["usage"]["held_tokens"], 0);
    assert_eq!(state.lock().unwrap().queries, 2);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn sequential_security_review(pool: sqlx::PgPool) {
    review_cycle(pool, SwarmTopology::Sequential).await;
}
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn parallel_security_review(pool: sqlx::PgPool) {
    review_cycle(pool, SwarmTopology::Parallel).await;
}
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn dag_security_review(pool: sqlx::PgPool) {
    review_cycle(pool, SwarmTopology::Dag).await;
}
