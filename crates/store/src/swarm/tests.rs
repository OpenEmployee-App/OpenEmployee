use super::*;
use openemployee_domain::{
    Target,
    swarm::{SwarmRisk, SwarmTopology},
};
use serde_json::json;
use sqlx::PgPool;

mod resources;

async fn fixture(pool: PgPool) -> (Store, Human, SwarmPlan) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let parent = store
        .submit(
            &admin,
            seeded.seats[0],
            "Check a case",
            json!({"request":"Check approval"}),
            "case",
        )
        .await
        .unwrap();
    sqlx::query("UPDATE tasks SET state='waiting' WHERE id=$1")
        .bind(parent.id)
        .execute(&pool)
        .await
        .unwrap();
    let mut plan: SwarmPlan = serde_json::from_str(include_str!(
        "../../../../fixtures/swarms/security-review.json"
    ))
    .unwrap();
    plan.parent_seat = parent.seat_id;
    plan.task_id = Some(parent.id);
    plan.nodes.truncate(2);
    plan.budget.max_parallel = 1;
    for node in &mut plan.nodes {
        node.seat_id = None;
        node.role = None;
        node.required_evidence.clear();
        node.risk = SwarmRisk::Write;
        node.capabilities = vec!["fixture.record.put".into()];
    }
    plan.policy.allowed_destinations = vec!["fixture".into()];
    plan.policy.allowed_capabilities = plan.nodes[0].capabilities.clone();
    plan.policy.allow_external_writes = true;
    plan.topology = SwarmTopology::Parallel;
    (store, admin, plan)
}

fn effect() -> Effect {
    Effect {
        capability: "fixture.record.put".into(),
        target: Target {
            connection: Uuid::from_u128(0xf102),
            resource: "demo/billing/check".into(),
        },
        arguments: serde_json::from_value(
            json!({"value":"ok","field":"status","expected_revision":0}),
        )
        .unwrap(),
    }
}

async fn start(store: &Store, human: &Human, plan: &SwarmPlan) -> Uuid {
    store.create_swarm_plan(human, plan.clone()).await.unwrap();
    let run = store.start_swarm_run(human, plan.id).await.unwrap();
    store
        .set_swarm_status(human, run.id, SwarmStatus::Running)
        .await
        .unwrap();
    run.id
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn concurrent_dispatch_and_stop_fence_both_leases(pool: PgPool) {
    let (store, admin, mut plan) = fixture(pool.clone()).await;
    for node in &mut plan.nodes {
        node.targets = vec![effect().target];
    }
    let (a, b) = tokio::join!(
        store.create_swarm_plan(&admin, plan.clone()),
        store.create_swarm_plan(&admin, plan.clone())
    );
    assert_eq!(a.unwrap(), b.unwrap());
    let run = start(&store, &admin, &plan).await;
    assert!(
        store
            .spawn_swarm_child(&admin, run, "security", Some(Uuid::new_v4()), "")
            .await
            .is_err()
    );
    let (a, b) = tokio::join!(
        store.spawn_swarm_child(&admin, run, "security", None, ""),
        store.spawn_swarm_child(&admin, run, "platform", None, "")
    );
    assert_ne!(a.is_ok(), b.is_ok(), "{a:?} {b:?}");
    let child = a.or(b).unwrap();
    let repeated = store
        .spawn_swarm_child(&admin, run, &child.node_id, None, "")
        .await
        .unwrap();
    assert_eq!(child, repeated);
    assert!(store.claim().await.unwrap().is_none());
    store
        .start_swarm_child(&admin, child.id, child.lease_token)
        .await
        .unwrap();
    let lease = store.claim().await.unwrap().unwrap();
    assert_eq!(Some(lease.task_id()), child.task_id);
    assert!(
        store
            .propose_swarm_effect(&admin, child.id, child.lease_token, "github", effect())
            .await
            .is_err()
    );
    let mut wrong = effect();
    wrong.target.resource = "demo/operations/other".into();
    assert!(store.propose(&lease, wrong).await.is_err());
    // Still covered by the seat's grant, but not the assigned node.
    let mut sibling = effect();
    sibling.target.resource = "demo/billing/other".into();
    assert!(store.propose(&lease, sibling).await.is_err());
    store
        .set_swarm_status(&admin, run, SwarmStatus::Paused)
        .await
        .unwrap();
    assert!(store.propose(&lease, effect()).await.is_err());
    store
        .set_swarm_status(&admin, run, SwarmStatus::Running)
        .await
        .unwrap();
    let next = store.claim().await.unwrap().unwrap();
    assert!(
        store
            .propose_swarm_effect(&admin, child.id, child.lease_token, "fixture", effect())
            .await
            .is_err()
    );
    store.emergency_stop_swarm(&admin, run).await.unwrap();
    assert!(store.propose(&next, effect()).await.is_err());
    let snap = store.swarm_snapshot(&admin, run).await.unwrap();
    assert_eq!(snap.children.len(), 1);
    assert_eq!(snap.children[0].state, "fenced");
    assert_eq!(snap.run.active_children, 0);
    assert_eq!(
        snap.events.last().unwrap().kind,
        openemployee_domain::swarm::SwarmEventKind::Canceled
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn normal_executor_obeys_swarm_approval_and_journals_one_receipt(pool: PgPool) {
    let (store, admin, mut plan) = fixture(pool.clone()).await;
    plan.nodes.truncate(1);
    sqlx::query("UPDATE grants SET grant_spec=grant_spec || '{\"require_review\":false}'::jsonb")
        .execute(&pool)
        .await
        .unwrap();
    let run = start(&store, &admin, &plan).await;
    let c = store
        .spawn_swarm_child(&admin, run, "security", None, "")
        .await
        .unwrap();
    store
        .start_swarm_child(&admin, c.id, c.lease_token)
        .await
        .unwrap();
    let lease = store.claim().await.unwrap().unwrap();
    let proposal = store
        .propose_swarm_effect(&admin, c.id, c.lease_token, "fixture", effect())
        .await
        .unwrap();
    assert!(
        store
            .prepare_fixture(&lease, proposal)
            .await
            .unwrap()
            .is_none()
    );
    let review = store
        .detail(&admin, lease.task_id())
        .await
        .unwrap()
        .review
        .unwrap();
    store
        .approve(&admin, proposal, &review.digest)
        .await
        .unwrap();
    let lease = store.claim().await.unwrap().unwrap();
    let permit = store
        .prepare_fixture(&lease, proposal)
        .await
        .unwrap()
        .unwrap();
    assert!(store.apply_fixture(&lease, &permit).await.unwrap());
    store.finish_fixture(&lease, permit).await.unwrap();
    store
        .finish_swarm_child(&admin, c.id, c.lease_token, "finished")
        .await
        .unwrap();
    store
        .set_swarm_status(&admin, run, SwarmStatus::Completed)
        .await
        .unwrap();
    let snap = store.swarm_snapshot(&admin, run).await.unwrap();
    assert_eq!(snap.run.status, SwarmStatus::Completed);
    assert_eq!(
        snap.events
            .iter()
            .filter(|e| e.kind == openemployee_domain::swarm::SwarmEventKind::ToolRequested)
            .count(),
        1
    );
    assert_eq!(
        store
            .detail(&admin, lease.task_id())
            .await
            .unwrap()
            .receipts
            .len(),
        1
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn exact_reservations_are_single_use_and_cannot_recycle_spend(pool: PgPool) {
    let (store, admin, mut plan) = fixture(pool).await;
    plan.budget.provider_budget_micros = 100;
    let run = start(&store, &admin, &plan).await;
    let key = Uuid::new_v4();
    let request = SwarmSettlement {
        provider_micros: 80,
        tool_calls: 2,
        input_tokens: 900,
        ..Default::default()
    };
    store
        .reserve_swarm_budget(&admin, run, key, request)
        .await
        .unwrap();
    store
        .reserve_swarm_budget(&admin, run, key, request)
        .await
        .unwrap();
    let huge = SwarmSettlement {
        provider_micros: u64::MAX,
        ..request
    };
    assert!(
        store
            .settle_swarm_budget(&admin, run, key, huge)
            .await
            .is_err()
    );
    let actual = SwarmSettlement {
        provider_micros: 60,
        tool_calls: 1,
        ..request
    };
    let (a, b) = tokio::join!(
        store.settle_swarm_budget(&admin, run, key, actual),
        store.settle_swarm_budget(&admin, run, key, actual)
    );
    a.unwrap();
    b.unwrap();
    assert!(
        store
            .settle_swarm_budget(&admin, run, key, request)
            .await
            .is_err()
    );
    assert!(
        store
            .reserve_swarm_budget(&admin, run, Uuid::new_v4(), request)
            .await
            .is_err()
    );
    let pending = Uuid::new_v4();
    let remainder = SwarmSettlement {
        provider_micros: 40,
        ..Default::default()
    };
    store
        .reserve_swarm_budget(&admin, run, pending, remainder)
        .await
        .unwrap();
    store.emergency_stop_swarm(&admin, run).await.unwrap();
    store
        .settle_swarm_budget(&admin, run, pending, remainder)
        .await
        .unwrap();
    let snap = store.swarm_snapshot(&admin, run).await.unwrap();
    assert_eq!(
        (
            snap.run.spent_micros,
            snap.run.input_tokens,
            snap.run.reserved_provider_micros
        ),
        (100, 900, 0)
    );
    assert_eq!(snap.run.status, SwarmStatus::Canceled);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn evaluation_requires_a_different_reviewer_and_a_current_step(pool: PgPool) {
    let (store, admin, mut plan) = fixture(pool.clone()).await;
    plan.nodes.truncate(1);
    plan.nodes[0].kind = SwarmNodeKind::Approval;
    plan.nodes[0].capabilities.clear();
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(plan.parent_seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let owner = store.add_employee(&admin, "Owner").await.unwrap();
    store
        .add_membership(&admin, owner.id, team, "owner")
        .await
        .unwrap();
    let owner = store
        .authenticate(&store.employee_session(&admin, owner.id).await.unwrap())
        .await
        .unwrap();
    let run = start(&store, &owner, &plan).await;
    let c = store
        .spawn_swarm_child(&owner, run, "security", None, "")
        .await
        .unwrap();
    assert!(c.task_id.is_none());
    store
        .start_swarm_child(&owner, c.id, c.lease_token)
        .await
        .unwrap();
    let evaluation = SwarmEvaluation {
        id: Uuid::new_v4(),
        run_id: run,
        node_id: Some("security".into()),
        evaluator: "owner".into(),
        status: "passed".into(),
        independent: true,
        details_digest: "a".repeat(64),
    };
    assert!(
        store
            .record_swarm_evaluation(&owner, evaluation.clone())
            .await
            .is_err()
    );
    assert!(
        store
            .finish_swarm_child(&owner, c.id, c.lease_token, "finished")
            .await
            .is_err()
    );
    store
        .record_swarm_evaluation(&admin, evaluation)
        .await
        .unwrap();
    store
        .finish_swarm_child(&owner, c.id, c.lease_token, "finished")
        .await
        .unwrap();
    store
        .set_swarm_status(&owner, run, SwarmStatus::Completed)
        .await
        .unwrap();
    assert_eq!(
        store.swarm_snapshot(&owner, run).await.unwrap().evaluations[0].evaluator,
        admin.id().to_string()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn scheduler_restarts_after_expiry_and_preserves_bound_approvals(pool: PgPool) {
    let (store, admin, mut plan) = fixture(pool.clone()).await;
    plan.topology = SwarmTopology::Sequential;
    plan.budget.max_parallel = 2;
    plan.nodes[0].max_attempts = 2;
    store.create_swarm_plan(&admin, plan.clone()).await.unwrap();
    let (a, b) = tokio::join!(
        store.start_swarm_run(&admin, plan.id),
        store.start_swarm_run(&admin, plan.id)
    );
    let run = a.unwrap().id;
    assert_eq!(b.unwrap().id, run);
    store.schedule_swarm(&admin, run).await.unwrap();
    let s = store.swarm_snapshot(&admin, run).await.unwrap();
    assert_eq!(s.children.len(), 1);
    assert_eq!(s.children[0].node_id, "security");
    let old = &s.children[0];
    let lease = store.claim().await.unwrap().unwrap();
    sqlx::query(
        "UPDATE swarm_children SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1",
    )
    .bind(old.id)
    .execute(&pool)
    .await
    .unwrap();
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    let next = restarted.claim().await.unwrap().unwrap();
    assert!(restarted.propose(&lease, effect()).await.is_err());
    assert_ne!(next.task_id(), lease.task_id());
    let s = restarted.swarm_snapshot(&admin, run).await.unwrap();
    assert_eq!(s.run.active_children, 1);
    let current = s.children.iter().find(|c| c.state == "running").unwrap();
    assert_ne!(current.execution_id, old.execution_id);
    assert!(
        restarted
            .replace_swarm_child(&admin, current.id, None)
            .await
            .is_err()
    );
    let proposal = restarted.propose(&next, effect()).await.unwrap();
    assert!(
        restarted
            .prepare_fixture(&next, proposal)
            .await
            .unwrap()
            .is_none()
    );
    let review = restarted
        .detail(&admin, next.task_id())
        .await
        .unwrap()
        .review
        .unwrap();
    restarted
        .approve(&admin, proposal, &review.digest)
        .await
        .unwrap();
    let next = restarted.claim().await.unwrap().unwrap();
    let permit = restarted
        .prepare_fixture(&next, proposal)
        .await
        .unwrap()
        .unwrap();
    restarted.apply_fixture(&next, &permit).await.unwrap();
    restarted.finish_fixture(&next, permit).await.unwrap();
    let platform = restarted.claim().await.unwrap().unwrap();
    assert_ne!(platform.task_id(), next.task_id());
    let s = restarted.swarm_snapshot(&admin, run).await.unwrap();
    assert_eq!(s.children.len(), 3);
    assert!(
        s.children
            .iter()
            .any(|c| c.node_id == "platform" && c.state == "running")
    );
    sqlx::query("UPDATE swarm_runs SET deadline=clock_timestamp()-interval '1 second' WHERE id=$1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    assert!(restarted.claim().await.unwrap().is_none());
    assert!(restarted.propose(&platform, effect()).await.is_err());
    let s = restarted.swarm_snapshot(&admin, run).await.unwrap();
    assert_eq!(s.run.status, SwarmStatus::Failed);
    assert_eq!(s.run.active_children, 0);
    assert_eq!(
        restarted
            .detail(&admin, next.task_id())
            .await
            .unwrap()
            .receipts
            .len(),
        1
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn takeover_never_replays_a_lost_write(pool: PgPool) {
    let (store, admin, mut plan) = fixture(pool.clone()).await;
    plan.nodes[0].max_attempts = 3;
    plan.budget.max_retries = 2;
    plan.policy.require_review_for_writes = false;
    sqlx::query("UPDATE grants SET grant_spec=grant_spec || '{\"require_review\":false}'::jsonb")
        .execute(&pool)
        .await
        .unwrap();
    let run = start(&store, &admin, &plan).await;
    store.schedule_swarm(&admin, run).await.unwrap();
    let child = store.swarm_snapshot(&admin, run).await.unwrap().children[0].id;
    let old = store.claim().await.unwrap().unwrap();
    let id = store
        .replace_swarm_child(&admin, child, None)
        .await
        .unwrap();
    assert!(store.propose(&old, effect()).await.is_err());
    let lease = store.claim().await.unwrap().unwrap();
    let proposal = store.propose(&lease, effect()).await.unwrap();
    let permit = store
        .prepare_fixture(&lease, proposal)
        .await
        .unwrap()
        .unwrap();
    assert!(store.apply_fixture(&lease, &permit).await.unwrap());
    assert!(store.replace_swarm_child(&admin, id, None).await.is_err());
    store
        .set_swarm_status(&admin, run, SwarmStatus::Paused)
        .await
        .unwrap();
    assert!(
        store
            .set_swarm_status(&admin, run, SwarmStatus::Running)
            .await
            .is_err()
    );
    let attempt: Uuid =
        sqlx::query_scalar("SELECT id FROM attempts WHERE proposal_id=$1 AND outcome='uncertain'")
            .bind(proposal)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(store.reconcile_fixture(&admin, attempt).await.unwrap());
    store
        .set_swarm_status(&admin, run, SwarmStatus::Running)
        .await
        .unwrap();
    store.advance_swarm(&admin, run).await.unwrap();
    assert!(store.replace_swarm_child(&admin, id, None).await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .detail(&admin, lease.task_id())
            .await
            .unwrap()
            .receipts
            .len(),
        1
    );
}
