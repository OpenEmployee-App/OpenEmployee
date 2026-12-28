use super::*;
use openemployee_store::rounds::{Plan, Report};

async fn plan(c: &Case) -> Plan {
    let (team_id, digest, primary): (Uuid, String, Uuid) =
        sqlx::query_as("SELECT team_id,role_digest,primary_model FROM seats WHERE id=$1")
            .bind(c.source)
            .fetch_one(c.store.postgres())
            .await
            .unwrap();
    let mut reports = vec![];
    for i in 1..=5 {
        let seat_id = c
            .store
            .deploy(
                &c.sender,
                Deploy {
                    team_id,
                    name: format!("Access coordinator {i}"),
                    role: "sender".into(),
                    digest: digest.clone(),
                    mode: Mode::Supervised,
                    primary,
                    fallback: None,
                    bindings: Default::default(),
                    company_requests: false,
                },
            )
            .await
            .unwrap();
        c.store
            .set_requester(&c.admin, seat_id, c.sender.id(), true)
            .await
            .unwrap();
        reports.push(Report {
            seat_id,
            question: format!("Confirm onboarding access for group {i}"),
            evidence: "Current onboarding checklist and team confirmation".into(),
        });
    }
    let now = Utc::now();
    Plan {
        revision: 1,
        project: "onboarding".into(),
        duty: "schedule".into(),
        period: "2026-12-11".into(),
        work_item: "Friday".into(),
        zone: "America/New_York".into(),
        outcome: "Confirm all five access checklists".into(),
        check_at: now + Duration::minutes(10),
        due_at: now + Duration::hours(2),
        reports,
    }
}

// Supply a pre-recorded, read-only checklist receipt for a named report.
// The separate cross-team operation must earn its own provider evidence.
async fn verify_report(store: &Store, owner: &Human, task: Uuid) {
    sqlx::query(include_str!(
        "../../../../store/src/tests/verified-report.sql"
    ))
    .bind(task)
    .bind("Access checklist independently checked")
    .execute(store.postgres())
    .await
    .unwrap();
    store.verify_outcome(owner, task, 1, None).await.unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_late_round_and_a_disputed_handoff_keep_one_manager_and_one_tracker_write(
    pool: sqlx::PgPool,
) {
    let mut c = Case::new(pool.clone(), true).await;
    let unrelated = c.promise;
    let lease = c.store.claim_live().await.unwrap().unwrap();
    let review = plan(&c).await;
    let (card, thread) = tokio::join!(
        c.store
            .plan_round(&c.sender, c.task, review.clone(), "card"),
        c.store
            .plan_round(&c.sender, c.task, review.clone(), "thread"),
    );
    let (round, created) = card.unwrap();
    let (same, repeated) = thread.unwrap();
    assert_eq!(same, round);
    assert_ne!(created, repeated);
    let round_id = serde_json::from_value(round["id"].clone()).unwrap();
    c.promise = serde_json::from_value(round["commitment_id"].clone()).unwrap();
    assert_ne!(c.promise, unrelated);
    let id = c.accepted().await;
    assert!(
        c.store
            .offer_delegation(&c.sender, c.task, c.offer())
            .await
            .is_err()
    );
    let child = c.store.delegate_peer(&lease, id).await.unwrap();
    assert!(c.store.delegate_peer(&lease, id).await.is_err());
    assert!(c.store.team_round(&c.recipient, round_id).await.is_err());
    assert!(c.store.detail(&c.sender, child).await.is_err());
    let request: Value = sqlx::query_scalar("SELECT input FROM tasks WHERE id=$1")
        .bind(child)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        request,
        json!({"assignment":{"instruction":c.offer().instruction,"duty":"access"}})
    );

    let mut waiting = vec![];
    for _ in 0..5 {
        let report = c.store.claim_live().await.unwrap().unwrap();
        assert_ne!(report.task_id(), child);
        c.store
            .hold(&report, "model_requested_review")
            .await
            .unwrap();
        waiting.push(report.task_id());
    }
    let last = waiting.pop().unwrap();
    for task in waiting {
        verify_report(&c.store, &c.sender, task).await;
    }
    assert_eq!(c.step().await, Step::AwaitingApproval { task_id: child });
    let proposal = c
        .store
        .detail(&c.recipient, child)
        .await
        .unwrap()
        .review
        .unwrap();
    assert!(
        c.store
            .approve(&c.sender, proposal.id, &proposal.digest)
            .await
            .is_err()
    );
    assert!(
        c.store
            .approve(&c.recipient, proposal.id, "stale")
            .await
            .is_err()
    );
    c.store
        .approve(&c.recipient, proposal.id, &proposal.digest)
        .await
        .unwrap();
    c.site.lost_write.store(1, Ordering::SeqCst);
    let Step::Reconciliation {
        task_id,
        attempt_id,
    } = c.step().await
    else {
        panic!("missing uncertain attempt")
    };
    assert_eq!(task_id, child);
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 1);
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    let runtime = Runtime::new(std::time::Duration::from_secs(15)).unwrap();
    assert_eq!(runtime.step(&restarted, None).await.unwrap(), Step::Idle);
    let pending = restarted.team_round(&c.sender, round_id).await.unwrap();
    assert_eq!(pending["expected"], 5);
    assert_eq!(pending["verified"], 4);
    assert_eq!(pending["owner_id"], json!(c.sender.id()));
    let blocked: Vec<_> = pending["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["attention"] == true)
        .collect();
    assert_eq!(blocked.len(), 1);
    assert_eq!(blocked[0]["task_id"], json!(last));
    assert!(pending["check_at"].is_string());
    assert!(!pending.to_string().contains(&child.to_string()));
    let inbox = restarted
        .decisions(&c.sender, Default::default())
        .await
        .unwrap();
    assert_eq!(inbox.round_checks.len(), 1);
    assert_eq!(inbox.round_checks[0].attention, 1);
    assert!(
        restarted
            .fulfill_commitment(&c.sender, c.promise, 1)
            .await
            .is_err()
    );
    assert!(
        runtime
            .reconcile(&restarted, &c.sender, attempt_id, None)
            .await
            .is_err()
    );
    assert!(
        !runtime
            .reconcile(&restarted, &c.recipient, attempt_id, None)
            .await
            .unwrap()
    );

    c.site.lost_write.store(0, Ordering::SeqCst);
    assert!(
        runtime
            .reconcile(&restarted, &c.recipient, attempt_id, None)
            .await
            .unwrap()
    );
    assert!(
        runtime
            .reconcile(&restarted, &c.recipient, attempt_id, None)
            .await
            .is_err()
    );
    assert_eq!(
        runtime.step(&restarted, None).await.unwrap(),
        Step::OutcomeReview { task_id: child }
    );
    let checked = restarted.detail(&c.recipient, child).await.unwrap();
    assert_eq!(checked.receipts.len(), 1);
    assert_eq!(checked.receipts[0].attempt_id, attempt_id);
    assert_eq!(
        checked.receipts[0].evidence,
        json!({"key":"ENG-7","fields":{"summary":"Review ready"},
               "applied_attempt":attempt_id,
               "record_version_sha256":openemployee_domain::sha256(b"\"issue-v42\"")})
    );
    let owner: Vec<Uuid> = sqlx::query_scalar(
        "SELECT actor_id FROM history WHERE task_id=$1 AND event='effect.reconciled'
         AND detail->>'attempt_id'=$2",
    )
    .bind(child)
    .bind(attempt_id.to_string())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(owner, [c.recipient.id()]);
    restarted
        .verify_outcome(&c.recipient, child, checked.task.revision, None)
        .await
        .unwrap();
    let returned = restarted.handoff_review(&c.sender, id).await.unwrap();
    assert_eq!(returned["status"], "reviewed");
    assert!(!returned.to_string().contains("ENG-7"));
    let parent = restarted.claim_live().await.unwrap().unwrap();
    assert_eq!(parent.task_id(), c.task);
    assert!(
        restarted
            .propose_outcome(&parent, "Wrong team receipt", &[attempt_id])
            .await
            .is_err()
    );
    restarted
        .propose_outcome(&parent, "Engineering confirmed the access handoff", &[id])
        .await
        .unwrap();
    restarted
        .verify_outcome(&c.sender, c.task, 2, None)
        .await
        .unwrap();
    assert!(
        restarted
            .fulfill_commitment(&c.sender, c.promise, 1)
            .await
            .is_err()
    );
    // Advance the fixture clock past the cutoff after return. Use the saved
    // timestamps, not wall-clock sleeps or a live scheduler.
    sqlx::query(
        "UPDATE team_round_assignments SET completed_at=clock_timestamp()-interval '2 minutes'
                 WHERE round_id=$1 AND completed_at IS NOT NULL",
    )
    .bind(round_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE team_rounds SET check_at=clock_timestamp()-interval '5 minutes' WHERE id=$1",
    )
    .bind(round_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE commitments SET due_at=clock_timestamp()-interval '1 minute' WHERE id=$1")
        .bind(c.promise)
        .execute(&pool)
        .await
        .unwrap();
    let late = restarted.team_round(&c.sender, round_id).await.unwrap();
    assert_eq!(late["missed"], true);
    assert_eq!(late["verified"], 4);
    verify_report(&restarted, &c.sender, last).await;
    let finished = restarted.team_round(&c.sender, round_id).await.unwrap();
    assert_eq!(finished["verified"], 5);
    assert_eq!(finished["expected"], 5);
    assert_eq!(finished["attention"], false);
    assert_eq!(finished["missed"], true);
    assert!(
        restarted
            .decisions(&c.sender, Default::default())
            .await
            .unwrap()
            .round_checks
            .is_empty()
    );
    restarted
        .fulfill_commitment(&c.sender, c.promise, 1)
        .await
        .unwrap();
    assert!(
        restarted
            .fulfill_commitment(&c.sender, c.promise, 1)
            .await
            .is_err()
    );
    let promises = restarted.commitments(&c.sender).await.unwrap();
    assert!(
        promises
            .iter()
            .any(|p| p.id == c.promise && p.seat_id == c.source && p.state == "fulfilled")
    );
    assert!(
        promises
            .iter()
            .any(|p| p.id == unrelated && p.state == "planned")
    );
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 1);
    assert_eq!(c.site.calls.load(Ordering::SeqCst), 0);
}
