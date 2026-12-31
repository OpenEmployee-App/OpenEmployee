use super::*;
use crate::{CallOrigin, CallStatus, TokenUsage};

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn withdrawn_sources_hide_previews_and_complete_exports_but_do_not_prevent_stop(
    pool: PgPool,
) {
    let (store, admin, plan) = fixture(pool.clone()).await;
    let run = start(&store, &admin, &plan).await;
    store.schedule_swarm(&admin, run).await.unwrap();
    let task = store.swarm_snapshot(&admin, run).await.unwrap().children[0]
        .task_id
        .unwrap();
    let withdraw = async |task| {
        sqlx::query("INSERT INTO task_knowledge_dependencies(task_id,citation_id,principal_id,collection_id,
            revision,digest,binding,generation) SELECT $1,gen_random_uuid(),principal_id,gen_random_uuid(),
            1,repeat('a',64),gen_random_uuid(),1 FROM seats WHERE id=$2")
            .bind(task).bind(plan.parent_seat).execute(&pool).await.unwrap();
    };
    withdraw(task).await;
    assert!(store.swarm_snapshot(&admin, run).await.is_err());
    let control = store.swarm_control(&admin, run).await.unwrap();
    assert_eq!(control["executions"], json!([]));
    assert_eq!(store.swarm_plans(&admin).await.unwrap(), vec![plan.clone()]);
    withdraw(plan.task_id.unwrap()).await;
    assert!(store.swarm_plans(&admin).await.unwrap().is_empty());
    assert!(store.swarm_plan(&admin, plan.id).await.is_err());
    assert!(store.swarm_plan_preview(&admin, plan.id).await.is_err());
    assert!(store.swarm_control(&admin, run).await.is_err());
    assert!(store.mobile_runs(&admin).await.unwrap().is_empty());
    store.emergency_stop_swarm(&admin, run).await.unwrap();
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn model_lease_expiry_releases_only_unsent_calls(pool: PgPool) {
    let (store, admin, mut plan) = fixture(pool.clone()).await;
    plan.budget.max_tokens = Some(1000);
    let seat = plan.parent_seat;
    let profile:Uuid=sqlx::query_scalar("INSERT INTO model_profiles(id,profile) VALUES(gen_random_uuid(),$1) RETURNING id")
        .bind(json!({"label":"Test","model":"local","endpoint":"http://127.0.0.1:1","max_call_micros":100,"data":{"scope":"all_authorized"}}))
        .fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE seats SET mode='supervised',primary_model=$1 WHERE id=$2")
        .bind(profile)
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
    store.company_budget(&admin, 10000).await.unwrap();
    sqlx::query("INSERT INTO seat_spend(seat_id,daily_ceiling,priority_reserve,reserve_priority) VALUES($1,10000,0,1)
        ON CONFLICT(seat_id) DO UPDATE SET daily_ceiling=10000").bind(seat).execute(&pool).await.unwrap();
    let run = start(&store, &admin, &plan).await;
    store.schedule_swarm(&admin, run).await.unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    sqlx::query("UPDATE tasks SET pinned_model=$1 WHERE id=$2")
        .bind(profile)
        .bind(lease.task_id())
        .execute(&pool)
        .await
        .unwrap();
    let reserve = async || {
        let mut tx = store.begin_reservation().await.unwrap();
        let model = crate::live::profile(&mut tx, profile)
            .await
            .unwrap()
            .unwrap();
        let key = crate::spend::reserve(&mut tx, &lease, &model, chrono::Utc::now())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        key
    };
    let first = reserve().await;
    let second = reserve().await;
    let meter = store
        .start_bounded_model_call(profile, CallOrigin::Task(first), Some(800))
        .await
        .unwrap();
    assert!(
        store
            .start_model_call(profile, CallOrigin::Task(second))
            .await
            .is_err()
    );
    assert!(
        store
            .start_bounded_model_call(profile, CallOrigin::Task(second), Some(201))
            .await
            .is_err()
    );
    let used = TokenUsage {
        input: 180,
        output: 80,
        cached: None,
        reasoning: None,
    };
    store
        .finish_model_call(meter, CallStatus::Success, Some(used), Some(25_001))
        .await
        .unwrap();
    let usage = store.swarm_control(&admin, run).await.unwrap();
    assert_eq!(usage["usage"]["provider_micros"], 26);
    assert_eq!(usage["usage"]["held_provider_micros"], 100);
    assert_eq!(usage["usage"]["held_tokens"], 0);
    assert_eq!(usage["usage"]["tokens"], 260);
    assert!(
        store
            .start_bounded_model_call(profile, CallOrigin::Task(second), Some(741))
            .await
            .is_err()
    );
    let unknown = store
        .start_bounded_model_call(profile, CallOrigin::Task(second), Some(740))
        .await
        .unwrap();
    let _unsent = reserve().await;
    store.emergency_stop_swarm(&admin, run).await.unwrap();
    store
        .finish_model_call(unknown, CallStatus::Unavailable, None, None)
        .await
        .unwrap();
    let final_usage = store.swarm_control(&admin, run).await.unwrap();
    assert_eq!(final_usage["usage"]["held_provider_micros"], 100);
    assert_eq!(final_usage["usage"]["held_tokens"], 740);
    assert_eq!(final_usage["usage"]["provider_micros"], 26);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn parallel_reservations_cannot_double_allocate_tokens_or_storage(pool: PgPool) {
    let (store, admin, mut plan) = fixture(pool.clone()).await;
    plan.budget.max_tokens = Some(100);
    plan.budget.storage_bytes = 100;
    let run = start(&store, &admin, &plan).await;
    let cap = SwarmSettlement {
        input_tokens: 45,
        output_tokens: 15,
        storage_bytes: 60,
        ..Default::default()
    };
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let (x, y) = tokio::join!(
        store.reserve_swarm_budget(&admin, run, a, cap),
        store.reserve_swarm_budget(&admin, run, b, cap)
    );
    assert_ne!(x.is_ok(), y.is_ok());
    store
        .settle_swarm_budget(&admin, run, if x.is_ok() { a } else { b }, cap)
        .await
        .unwrap();
    let excess = SwarmSettlement {
        input_tokens: 41,
        ..Default::default()
    };
    assert!(
        store
            .reserve_swarm_budget(&admin, run, Uuid::new_v4(), excess)
            .await
            .is_err()
    );
    store.schedule_swarm(&admin, run).await.unwrap();
    let task = store.swarm_snapshot(&admin, run).await.unwrap().children[0]
        .task_id
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(storage(&mut tx, task, 41).await.is_err());
    storage(&mut tx, task, 40).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        store.swarm_control(&admin, run).await.unwrap()["usage"]["storage_bytes"],
        100
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn workspace_limits_follow_attempts_and_stop_closes_the_lease(pool: PgPool) {
    let (store, admin, mut plan) = fixture(pool.clone()).await;
    plan.budget.max_parallel = 2;
    plan.budget.max_workspaces = Some(2);
    plan.budget.max_browser_sessions = Some(1);
    plan.budget.max_workspace_seconds = Some(125);
    let run = start(&store, &admin, &plan).await;
    store.schedule_swarm(&admin, run).await.unwrap();
    let snap = store.swarm_snapshot(&admin, run).await.unwrap();
    let seat = plan.parent_seat;
    sqlx::query("INSERT INTO workspace_hosts(name,provider,capacity,warm_seconds) VALUES('test.host','simulated',1,0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO workspaces(seat_id,host,simulation_disk) VALUES($1,'test.host',gen_random_uuid())")
        .bind(seat).execute(&pool).await.unwrap();
    let open = async |task: Uuid, purpose: &str, duration: i32| -> Result<Uuid, Error> {
        let mut tx = pool.begin().await?;
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO workspace_leases(id,seat_id,actor_id,purpose,expires_at,requested_at)
          SELECT $1,$2,$3,$4,now()+make_interval(secs=>$5),now()",
        )
        .bind(id)
        .bind(seat)
        .bind(admin.id())
        .bind(purpose)
        .bind(f64::from(duration))
        .execute(&mut *tx)
        .await?;
        workspace(&mut tx, task, id).await?;
        tx.commit().await?;
        Ok(id)
    };
    let first = snap.children[0].task_id.unwrap();
    let second = snap.children[1].task_id.unwrap();
    let (a, b) = tokio::join!(open(first, "browser", 60), open(second, "browser", 60));
    assert_ne!(a.is_ok(), b.is_ok(), "{a:?} {b:?}");
    assert!(open(second, "code", 66).await.is_err());
    open(second, "code", 65).await.unwrap();
    let usage = store.swarm_control(&admin, run).await.unwrap();
    assert_eq!(usage["usage"]["active_workspaces"], 2);
    assert_eq!(usage["usage"]["workspace_seconds"], 125);
    store.emergency_stop_swarm(&admin, run).await.unwrap();
    assert_eq!(
        store.swarm_control(&admin, run).await.unwrap()["usage"]["active_workspaces"],
        0
    );
    assert!(open(first, "code", 1).await.is_err());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn delayed_reviews_cannot_bless_replacements(pool: PgPool) {
    let (store, admin, mut plan) = fixture(pool.clone()).await;
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(plan.parent_seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let owner = store.add_employee(&admin, "Reviewer owner").await.unwrap();
    store
        .add_membership(&admin, owner.id, team, "owner")
        .await
        .unwrap();
    let owner = store
        .authenticate(&store.employee_session(&admin, owner.id).await.unwrap())
        .await
        .unwrap();
    plan.nodes.truncate(1);
    plan.nodes[0].kind = SwarmNodeKind::Approval;
    plan.nodes[0].capabilities.clear();
    plan.nodes[0].max_attempts = 2;
    let run = start(&store, &owner, &plan).await;
    store.schedule_swarm(&owner, run).await.unwrap();
    let old = store.swarm_snapshot(&owner, run).await.unwrap().children[0].clone();
    let next = store
        .replace_swarm_child(&owner, old.id, None)
        .await
        .unwrap();
    let active = store
        .swarm_snapshot(&owner, run)
        .await
        .unwrap()
        .children
        .into_iter()
        .find(|c| c.id == next)
        .unwrap();
    let review = SwarmEvaluation {
        id: Uuid::new_v4(),
        run_id: run,
        node_id: Some(old.node_id.clone()),
        evaluator: "untrusted".into(),
        status: "passed".into(),
        independent: true,
        details_digest: "c".repeat(64),
    };
    let proof = SwarmEvidence {
        id: Uuid::new_v4(),
        run_id: run,
        node_id: old.node_id.clone(),
        kind: "review".into(),
        digest: "d".repeat(64),
        source_revision: None,
        artifact_id: None,
        verified: true,
    };
    for execution in [None, Some(old.execution_id)] {
        assert!(
            store
                .record_swarm_evaluation_for(&admin, review.clone(), execution)
                .await
                .is_err()
        );
        assert!(
            store
                .record_swarm_evidence_for(&admin, proof.clone(), execution)
                .await
                .is_err()
        );
    }
    store
        .record_swarm_evidence_for(&admin, proof, Some(active.execution_id))
        .await
        .unwrap();
    store
        .record_swarm_evaluation_for(&admin, review, Some(active.execution_id))
        .await
        .unwrap();
    store.advance_swarm(&owner, run).await.unwrap();
    assert_eq!(
        store.swarm_snapshot(&owner, run).await.unwrap().run.status,
        SwarmStatus::Completed
    );
}
