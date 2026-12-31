use openemployee_domain::swarm::{
    SwarmBudget, SwarmChild, SwarmEvaluation, SwarmEvidence, SwarmNode, SwarmNodeKind, SwarmPlan,
    SwarmPolicy, SwarmRisk, SwarmStatus, SwarmTopology,
};
use uuid::Uuid;

fn plan(nodes: Vec<SwarmNode>) -> SwarmPlan {
    SwarmPlan {
        id: Uuid::new_v4(),
        parent_seat: Uuid::new_v4(),
        task_id: Some(Uuid::new_v4()),
        commitment_id: None,
        title: "Review a pull request".into(),
        objective: "Run independent security checks and collect evidence".into(),
        topology: SwarmTopology::Dag,
        nodes,
        budget: SwarmBudget::default(),
        policy: SwarmPolicy::default(),
        revision: 1,
    }
}

fn node(id: &str, depends_on: &[&str]) -> SwarmNode {
    SwarmNode {
        id: id.into(),
        title: id.into(),
        kind: SwarmNodeKind::Specialist,
        depends_on: depends_on.iter().map(|item| (*item).into()).collect(),
        seat_id: None,
        role: Some("security-engineer".into()),
        capabilities: vec!["repo.read".into()],
        targets: Vec::new(),
        required_evidence: vec!["review.receipt".into()],
        risk: SwarmRisk::Read,
        max_attempts: 1,
        allow_spawn: false,
    }
}

#[test]
fn accepts_a_bounded_dag_and_produces_stable_digest() {
    let value = plan(vec![
        node("lint", &[]),
        node("security", &[]),
        node("summary", &["lint", "security"]),
    ]);
    value.validate().unwrap();
    assert_eq!(value.digest(), value.digest());
}

#[test]
fn rejects_cycles_and_unknown_dependencies() {
    let mut cycle = plan(vec![node("a", &["b"]), node("b", &["a"])]);
    assert!(cycle.validate().is_err());
    cycle.nodes[1].depends_on = vec!["missing".into()];
    assert!(cycle.validate().is_err());
}

#[test]
fn rejects_child_spawn_without_explicit_policy() {
    let mut value = plan(vec![node("worker", &[])]);
    value.nodes[0].allow_spawn = true;
    assert!(value.validate().is_err());
    value.policy.allow_child_spawning = true;
    value.validate().unwrap();
}

#[test]
fn rejects_excessive_attempts_and_invalid_capabilities() {
    let mut value = plan(vec![node("worker", &[])]);
    value.nodes[0].max_attempts = 9;
    assert!(value.validate().is_err());
    value.nodes[0].max_attempts = 1;
    value.nodes[0].capabilities = vec!["bad capability".into()];
    assert!(value.validate().is_err());
}

#[test]
fn status_transitions_cannot_reopen_terminal_runs() {
    assert!(SwarmStatus::Queued.can_transition(SwarmStatus::Running));
    assert!(SwarmStatus::Running.can_transition(SwarmStatus::Paused));
    assert!(SwarmStatus::Paused.can_transition(SwarmStatus::Running));
    assert!(!SwarmStatus::Completed.can_transition(SwarmStatus::Running));
    assert!(!SwarmStatus::Canceled.can_transition(SwarmStatus::Queued));
}

#[test]
fn node_action_is_scoped_by_capability_destination_and_review_policy() {
    let mut value = plan(vec![node("worker", &[])]);
    value.nodes[0].capabilities = vec!["repo.read".into(), "repo.write".into()];
    value.policy.allowed_capabilities = vec!["repo.read".into(), "repo.write".into()];
    value.policy.allowed_destinations = vec!["github".into()];
    value.policy.require_review_for_writes = true;
    assert_eq!(
        value.check_node_action("worker", "repo.read", "github"),
        Ok(false)
    );
    value.nodes[0].risk = openemployee_domain::swarm::SwarmRisk::Write;
    assert_eq!(
        value.check_node_action("worker", "repo.write", "github"),
        Ok(true)
    );
    assert!(
        value
            .check_node_action("worker", "repo.write", "jira")
            .is_err()
    );
}

#[test]
fn security_review_fixture_is_a_valid_bounded_plan() {
    let plan: SwarmPlan = serde_json::from_str(include_str!(
        "../../../fixtures/swarms/security-review.json"
    ))
    .unwrap();
    plan.validate().unwrap();
    assert_eq!(plan.nodes.len(), 3);
    assert_eq!(plan.budget.max_parallel, 2);
}

#[test]
fn security_review_fixture_reaches_completion_only_with_all_receipts() {
    let plan: SwarmPlan = serde_json::from_str(include_str!(
        "../../../fixtures/swarms/security-review.json"
    ))
    .unwrap();
    let run_id = Uuid::new_v4();
    let child = |node_id: &str| SwarmChild {
        id: Uuid::new_v4(),
        run_id,
        node_id: node_id.into(),
        task_id: Some(Uuid::new_v4()),
        execution_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        state: "finished".into(),
        seat_id: None,
        grant_digest: "a".repeat(64),
        started_at: None,
        finished_at: None,
    };
    let evidence = |node_id: &str, kind: &str| SwarmEvidence {
        id: Uuid::new_v4(),
        run_id,
        node_id: node_id.into(),
        kind: kind.into(),
        digest: "b".repeat(64),
        source_revision: Some("fixture".into()),
        artifact_id: None,
        verified: true,
    };
    let children = plan
        .nodes
        .iter()
        .map(|node| child(&node.id))
        .collect::<Vec<_>>();
    let proof = plan
        .nodes
        .iter()
        .flat_map(|node| {
            node.required_evidence
                .iter()
                .map(|kind| evidence(&node.id, kind))
        })
        .collect::<Vec<_>>();
    let evaluation = SwarmEvaluation {
        id: Uuid::new_v4(),
        run_id,
        node_id: Some("owner".into()),
        evaluator: "independent-owner-check".into(),
        status: "passed".into(),
        independent: true,
        details_digest: "c".repeat(64),
    };
    assert_eq!(
        plan.completion_blocker(&children, &proof, &[evaluation]),
        None
    );
}

#[test]
fn budget_reservation_rejects_any_single_dimension_overage() {
    let budget = SwarmBudget::default();
    assert!(budget.permits_reservation(1, 1, 1, 1));
    assert!(!budget.permits_reservation(budget.provider_budget_micros + 1, 1, 1, 1));
    assert!(!budget.permits_reservation(1, budget.max_tool_calls + 1, 1, 1));
    assert!(!budget.permits_reservation(1, 1, budget.max_messages + 1, 1));
    assert!(!budget.permits_reservation(1, 1, 1, budget.storage_bytes + 1));
}

#[test]
fn completion_requires_verified_evidence_and_independent_evaluations() {
    let mut plan = plan(vec![
        node("review", &[]),
        SwarmNode {
            kind: SwarmNodeKind::Evaluator,
            ..node("judge", &["review"])
        },
    ]);
    plan.nodes[0].required_evidence = vec!["review.receipt".into()];
    plan.nodes[1].required_evidence = vec!["evaluation.receipt".into()];
    let child = |node_id: &str| SwarmChild {
        id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        node_id: node_id.into(),
        task_id: None,
        execution_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        state: "finished".into(),
        seat_id: None,
        grant_digest: "grant".into(),
        started_at: None,
        finished_at: None,
    };
    let evidence = |node_id: &str, kind: &str, verified: bool| SwarmEvidence {
        id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        node_id: node_id.into(),
        kind: kind.into(),
        digest: "digest".into(),
        source_revision: None,
        artifact_id: None,
        verified,
    };
    let evaluation = SwarmEvaluation {
        id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        node_id: Some("judge".into()),
        evaluator: "independent-check".into(),
        status: "passed".into(),
        independent: true,
        details_digest: "digest".into(),
    };
    assert_eq!(
        plan.completion_blocker(&[child("review"), child("judge")], &[], &[]),
        Some("swarm node is missing verified evidence")
    );
    let proof = vec![
        evidence("review", "review.receipt", true),
        evidence("judge", "evaluation.receipt", true),
    ];
    assert_eq!(
        plan.completion_blocker(&[child("review"), child("judge")], &proof, &[]),
        Some("swarm node is missing an independent passing evaluation")
    );
    assert_eq!(
        plan.completion_blocker(&[child("review"), child("judge")], &proof, &[evaluation]),
        None
    );
    plan.nodes[0].required_evidence = vec!["missing".into()];
    assert!(
        plan.completion_blocker(&[child("review"), child("judge")], &proof, &[])
            .is_some()
    );
}

#[test]
fn ready_nodes_follow_successful_dependencies_and_do_not_repeat_attempts() {
    let plan = plan(vec![node("first", &[]), node("second", &["first"])]);
    let child = |node_id: &str, state: &str| SwarmChild {
        id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        node_id: node_id.into(),
        task_id: None,
        execution_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        state: state.into(),
        seat_id: None,
        grant_digest: "grant".into(),
        started_at: None,
        finished_at: None,
    };
    assert_eq!(plan.ready_nodes(&[]), vec!["first"]);
    assert!(plan.ready_nodes(&[child("first", "running")]).is_empty());
    assert_eq!(
        plan.ready_nodes(&[child("first", "finished")]),
        vec!["second"]
    );
    assert!(
        plan.ready_nodes(&[child("first", "finished"), child("second", "failed")])
            .is_empty()
    );
}
