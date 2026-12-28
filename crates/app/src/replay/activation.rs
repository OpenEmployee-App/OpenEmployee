use super::*;
use openemployee_store::{Error, Preparation, ProviderResult, SkillPin};

impl Learning {
    async fn employee(&self, role: &str) -> Human {
        let id = self.store.add_employee(&self.admin, role).await.unwrap().id;
        self.store
            .add_membership(&self.admin, id, self.team, role)
            .await
            .unwrap();
        self.store
            .authenticate(&self.store.employee_session(&self.admin, id).await.unwrap())
            .await
            .unwrap()
    }

    async fn method(&self, author: &Human, text: &str) -> (Uuid, Uuid) {
        self.named_method(author, "check", text).await
    }

    async fn named_method(&self, author: &Human, name: &str, text: &str) -> (Uuid, Uuid) {
        let task = self
            .store
            .submit(
                &self.admin,
                self.seat,
                "Review method",
                json!({}),
                &Uuid::new_v4().to_string(),
            )
            .await
            .unwrap();
        let feedback = self
            .store
            .correct(
                author,
                task.id,
                Correction {
                    scope: FeedbackScope::Task,
                    revision: 1,
                    note: "Check against current records.".into(),
                },
            )
            .await
            .unwrap();
        let lease = self.store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), task.id);
        self.store.hold(&lease, "teaching").await.unwrap();
        let version = self
            .store
            .suggest_skill(
                author,
                task.id,
                serde_json::from_value(json!({
                    "name":name,"duty":"match","method":text,
                    "basis":{"kind":"feedback","feedback_id":feedback}
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        (version, feedback)
    }

    async fn replay(&self, who: &Human, version: Uuid) -> bool {
        let result = run_skill(&self.store, who, self.seat, version, self.profile)
            .await
            .ok()
            .unwrap();
        assert_eq!(result["passed"], true);
        result["activated"].as_bool().unwrap()
    }

    pub(super) async fn approved(&self, runtime: &Runtime, key: &str) -> (Uuid, Uuid) {
        let task = self
            .store
            .submit(
                &self.admin,
                self.seat,
                "Process",
                json!({"request":"PRIVATE request"}),
                key,
            )
            .await
            .unwrap();
        assert_eq!(
            runtime.step(&self.store, None).await.unwrap(),
            Step::AwaitingApproval { task_id: task.id }
        );
        let proposal = self
            .store
            .detail(&self.admin, task.id)
            .await
            .unwrap()
            .review
            .unwrap();
        self.store
            .approve(&self.admin, proposal.id, &proposal.digest)
            .await
            .unwrap();
        (task.id, proposal.id)
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn authored_methods_require_a_reviewed_outcome_with_current_authority(pool: sqlx::PgPool) {
    let f = learning(&pool).await;
    let reviewer = f.employee("reviewer").await;
    let runtime = Runtime::new(std::time::Duration::from_secs(5)).unwrap();
    let (task, _) = f.approved(&runtime, "manual-method").await;
    let Step::Verified { attempt_id, .. } = runtime.step(&f.store, None).await.unwrap() else {
        panic!("expected a verified effect")
    };
    assert_eq!(
        runtime.step(&f.store, None).await.unwrap(),
        Step::OutcomeReview { task_id: task }
    );
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let submit = |id: Uuid| {
        client
            .post(format!("{}/api/v1/tasks/{id}/skills", f.url))
            .bearer_auth(&f.token)
            .json(&json!({
                "name":"check","duty":"match","method":"Check the remittance reference.",
                "basis":{"kind":"receipt","attempt_id":attempt_id}
            }))
            .send()
    };
    assert_eq!(submit(task).await.unwrap().status(), StatusCode::FORBIDDEN);
    let revision = f.store.detail(&f.admin, task).await.unwrap().task.revision;
    f.store
        .verify_outcome(&reviewer, task, revision, None)
        .await
        .unwrap();
    let response = submit(task).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let id: Uuid =
        serde_json::from_value(response.json::<Value>().await.unwrap()["id"].clone()).unwrap();
    assert!(!f.replay(&f.admin, id).await);
    let other = f
        .store
        .submit(&f.admin, f.seat, "Other", json!({}), "other")
        .await
        .unwrap();
    assert_eq!(
        submit(other.id).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    f.store
        .add_membership(&f.admin, reviewer.id(), f.team, "member")
        .await
        .unwrap();
    assert_eq!(submit(task).await.unwrap().status(), StatusCode::FORBIDDEN);
    let history = f.store.seat_skills(&f.admin, f.seat).await.unwrap();
    assert_eq!(history.len(), 1);
    assert!(!history[0].generated && history[0].replayed && history[0].method.is_none());
    assert!(
        f.store
            .prepare_skill_replay(&f.admin, f.seat, id, f.profile)
            .await
            .is_err()
    );
    assert!(
        f.store
            .pin_skill(
                &f.admin,
                f.seat,
                "check",
                SkillPin {
                    expected: None,
                    version: Some(id)
                }
            )
            .await
            .is_err()
    );
    assert_eq!(f.writes.load(Ordering::SeqCst), 1);
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn replay_result_belongs_to_the_original_reviewer_assignment(pool: sqlx::PgPool) {
    let f = learning(&pool).await;
    let reviewer = f.employee("reviewer").await;
    let (candidate, _) = f.method(&f.admin, "Compare verified records.").await;
    f.store
        .set_skill_review(&f.admin, f.seat, true)
        .await
        .unwrap();
    let run = f
        .store
        .prepare_skill_replay(&reviewer, f.seat, candidate, f.profile)
        .await
        .unwrap();
    let suite = serde_json::from_value(run.suite.clone()).unwrap();
    let result = evaluate(&f.store, &run.profile, &suite, Some(&run.hint))
        .await
        .ok()
        .unwrap();
    assert_eq!(result["passed"], true);
    assert!(matches!(
        f.store.finish_skill_replay(&f.admin, &run, &result).await,
        Err(Error::Denied)
    ));
    for role in ["member", "reviewer"] {
        f.store
            .add_membership(&f.admin, reviewer.id(), f.team, role)
            .await
            .unwrap();
    }
    assert!(matches!(
        f.store.finish_skill_replay(&reviewer, &run, &result).await,
        Err(Error::Denied)
    ));
    let history = f.store.seat_skills(&reviewer, f.seat).await.unwrap();
    assert!(!history[0].active && !history[0].replayed);
    assert!(f.replay(&reviewer, candidate).await);
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn automatic_promotion_requires_owner_opt_in_before_and_after_the_call(pool: sqlx::PgPool) {
    let f = learning(&pool).await;
    let owner = f.employee("owner").await;
    let reviewer = f.employee("reviewer").await;
    let (method, _) = f.method(&reviewer, "Verify the current record.").await;
    for auto in [true, false] {
        let trial = f
            .store
            .prepare_skill_replay(&reviewer, f.seat, method, f.profile)
            .await
            .unwrap();
        let suite = serde_json::from_value(trial.suite.clone()).unwrap();
        let result = evaluate(&f.store, &trial.profile, &suite, Some(&trial.hint))
            .await
            .ok()
            .unwrap();
        assert_eq!(result["passed"], true);
        f.store
            .set_skill_review(&owner, f.seat, auto)
            .await
            .unwrap();
        assert!(
            !f.store
                .finish_skill_replay(&reviewer, &trial, &result)
                .await
                .unwrap()
        );
    }
    let history = f.store.seat_skills(&owner, f.seat).await.unwrap();
    assert!(history[0].replayed && !history[0].active);
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_late_pass_cannot_reverse_a_rollback_or_interrupted_opt_in(pool: sqlx::PgPool) {
    let f = learning(&pool).await;
    let reviewer = f.employee("reviewer").await;
    let (prior, _) = f.method(&reviewer, "Check the source.").await;
    let (other, _) = f.method(&reviewer, "Check all records.").await;
    let (candidate, _) = f.method(&reviewer, "Recheck the reference.").await;
    let (separate, _) = f.named_method(&reviewer, "dates", "Compare dates.").await;
    for id in [prior, other, separate] {
        assert!(!f.replay(&reviewer, id).await);
    }
    let pin = |name, expected, version| {
        f.store.pin_skill(
            &f.admin,
            f.seat,
            name,
            SkillPin {
                expected,
                version: Some(version),
            },
        )
    };
    pin("check", None, prior).await.unwrap();
    f.store
        .set_skill_review(&f.admin, f.seat, true)
        .await
        .unwrap();
    for change in ["rollback", "opt-in", "unrelated"] {
        let run = f
            .store
            .prepare_skill_replay(&reviewer, f.seat, candidate, f.profile)
            .await
            .unwrap();
        let suite = serde_json::from_value(run.suite.clone()).unwrap();
        let result = evaluate(&f.store, &run.profile, &suite, Some(&run.hint))
            .await
            .ok()
            .unwrap();
        assert_eq!(result["passed"], true);
        match change {
            "rollback" => {
                pin("check", Some(prior), other).await.unwrap();
                pin("check", Some(other), prior).await.unwrap();
            }
            "opt-in" => {
                for auto in [false, true] {
                    f.store
                        .set_skill_review(&f.admin, f.seat, auto)
                        .await
                        .unwrap();
                }
            }
            _ => {
                pin("dates", None, separate).await.unwrap();
                f.store
                    .set_skill_review(&f.admin, f.seat, true)
                    .await
                    .unwrap();
            }
        }
        let promoted = f
            .store
            .finish_skill_replay(&reviewer, &run, &result)
            .await
            .unwrap();
        assert_eq!(promoted, change == "unrelated", "{change}");
        let history = f.store.seat_skills(&f.admin, f.seat).await.unwrap();
        assert!(history.iter().any(|v| v.id == candidate && v.replayed));
        let pinned = if promoted { candidate } else { prior };
        assert!(history.iter().any(|v| v.id == pinned && v.active));
    }
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn task_method_record_distinguishes_planning_receipt_and_review(pool: sqlx::PgPool) {
    let f = learning(&pool).await;
    let reviewer = f.employee("reviewer").await;
    let runtime = Runtime::new(std::time::Duration::from_secs(5)).unwrap();
    let (original, source) = f.method(&reviewer, "Check the original statement.").await;
    let (replacement, _) = f.method(&reviewer, "Check the replacement register.").await;
    f.store
        .set_skill_review(&f.admin, f.seat, true)
        .await
        .unwrap();
    assert!(f.replay(&reviewer, original).await);
    let (task, _) = f.approved(&runtime, "record").await;
    let url = format!("{}/api/v1/tasks/{task}/learning/record", f.url);
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let read = async || {
        let response = http.get(&url).bearer_auth(&f.token).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "private, no-store");
        let tag = response.headers()["etag"].clone();
        let body = response.text().await.unwrap();
        assert!(!body.contains("PRIVATE") && !body.contains("replacement register"));
        (serde_json::from_str::<Value>(&body).unwrap(), tag)
    };
    let (ready, _) = read().await;
    assert_eq!(ready["methods"][0]["id"], json!(original));
    assert_eq!(ready["methods"][0]["planned"], true);
    assert_eq!(ready["methods"][0]["attempts"], json!([]));
    let Step::Verified { attempt_id, .. } = runtime.step(&f.store, None).await.unwrap() else {
        panic!()
    };
    let (sent, _) = read().await;
    let attempt = &sent["methods"][0]["attempts"][0];
    assert_eq!(attempt["id"], json!(attempt_id));
    assert_eq!(attempt["status"], "verified");
    assert_eq!(attempt["reviewed_evidence"], false);
    assert!(matches!(
        runtime.step(&f.store, None).await.unwrap(),
        Step::OutcomeReview { .. }
    ));
    let revision = f.store.detail(&f.admin, task).await.unwrap().task.revision;
    f.store
        .verify_outcome(&f.admin, task, revision, None)
        .await
        .unwrap();
    assert!(f.replay(&reviewer, replacement).await);
    let (settled, tag) = read().await;
    assert_eq!(settled["methods"].as_array().unwrap().len(), 1);
    let method = &settled["methods"][0];
    assert_eq!(method["id"], json!(original));
    assert_eq!(method["pinned"], false);
    assert_eq!(method["attempts"][0]["reviewed_evidence"], true);
    let check = || {
        http.head(&url)
            .bearer_auth(&f.token)
            .header("if-match", &tag)
            .send()
    };
    assert_eq!(check().await.unwrap().status(), StatusCode::NO_CONTENT);
    let old = "\"old\"".parse().unwrap();
    for (first, second, expected) in [
        (&tag, &tag, StatusCode::NO_CONTENT),
        (&tag, &old, StatusCode::PRECONDITION_FAILED),
        (&old, &tag, StatusCode::PRECONDITION_FAILED),
        (&old, &old, StatusCode::PRECONDITION_FAILED),
    ] {
        let response = http
            .head(&url)
            .bearer_auth(&f.token)
            .header("if-match", first)
            .header("if-match", second)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        assert_eq!(response.headers()["cache-control"], "private, no-store");
    }
    f.store.revoke_feedback(&reviewer, source).await.unwrap();
    assert_eq!(
        check().await.unwrap().status(),
        StatusCode::PRECONDITION_FAILED
    );
    let (after, _) = read().await;
    assert_eq!(after["methods"], json!([]));
    assert!(!after.to_string().contains(&original.to_string()));
    assert_eq!(f.writes.load(Ordering::SeqCst), 1);
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn approved_effect_retains_its_method_until_settlement_and_rollback(pool: sqlx::PgPool) {
    let f = learning(&pool).await;
    let owner = f.employee("owner").await;
    let reviewer = f.employee("reviewer").await;
    let runtime = Runtime::new(std::time::Duration::from_secs(5)).unwrap();
    let (prior, _) = f
        .method(&reviewer, "Check the source before processing.")
        .await;
    let (next, note) = f
        .method(&reviewer, "Check both parties against the source.")
        .await;
    let pin = |expected, version| SkillPin {
        expected,
        version: Some(version),
    };
    assert!(!f.replay(&reviewer, prior).await);
    assert!(
        f.store
            .pin_skill(&reviewer, f.seat, "check", pin(None, prior))
            .await
            .is_err()
    );
    assert!(
        f.store
            .set_skill_review(&reviewer, f.seat, true)
            .await
            .is_err()
    );
    f.store
        .pin_skill(&owner, f.seat, "check", pin(None, prior))
        .await
        .unwrap();
    f.store
        .set_skill_review(&owner, f.seat, true)
        .await
        .unwrap();
    let (task, proposal) = f.approved(&runtime, "first").await;
    assert!(!f.replay(&reviewer, next).await);
    assert!(
        f.store
            .pin_skill(&owner, f.seat, "check", pin(Some(prior), next))
            .await
            .is_err()
    );
    let Step::Verified {
        task_id,
        attempt_id,
    } = runtime.step(&f.store, None).await.unwrap()
    else {
        panic!("approved effect was lost or re-planned")
    };
    assert_eq!(task_id, task);
    assert_eq!(f.writes.load(Ordering::SeqCst), 1);
    let receipt = async || {
        sqlx::query_as::<_, (Uuid, Vec<Uuid>, Uuid, Value)>(
            "SELECT a.proposal_id,a.skill_versions,a.model_id,r.evidence FROM attempts a
         JOIN receipts r ON r.attempt_id=a.id WHERE a.id=$1 AND r.verified",
        )
        .bind(attempt_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let original = receipt().await;
    assert_eq!(original.0, proposal);
    assert_eq!(original.1, vec![prior]);
    assert_eq!(original.2, f.profile);
    assert!(f.replay(&reviewer, next).await);
    assert_eq!(
        runtime.step(&f.store, None).await.unwrap(),
        Step::OutcomeReview { task_id: task }
    );
    let (second, _) = f.approved(&runtime, "second").await;
    let pinned = async |id| {
        sqlx::query_scalar::<_, Vec<Uuid>>("SELECT plan_skills FROM tasks WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    assert_eq!(pinned(second).await, vec![next]);
    f.store.revoke_feedback(&reviewer, note).await.unwrap();
    assert_eq!(
        runtime.step(&f.store, None).await.unwrap(),
        Step::Held { task_id: second }
    );
    assert_eq!(f.writes.load(Ordering::SeqCst), 1);
    f.store
        .pin_skill(&owner, f.seat, "check", pin(Some(next), prior))
        .await
        .unwrap();
    assert!(
        f.store
            .pin_skill(&owner, f.seat, "check", pin(Some(prior), next))
            .await
            .is_err()
    );
    let (third, _) = f.approved(&runtime, "third").await;
    assert_eq!(pinned(third).await, vec![prior]);
    assert_eq!(receipt().await, original);
    let history = f.store.seat_skills(&owner, f.seat).await.unwrap();
    assert_eq!(history.len(), 2);
    assert!(
        history
            .iter()
            .any(|s| s.id == prior && s.active && s.method.is_some())
    );
    assert!(
        history
            .iter()
            .any(|s| s.id == next && !s.active && s.method.is_none())
    );
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_journaled_effect_rechecks_the_current_method_source_before_writing(pool: sqlx::PgPool) {
    let f = learning(&pool).await;
    let owner = f.employee("owner").await;
    let reviewer = f.employee("reviewer").await;
    let runtime = Runtime::new(std::time::Duration::from_secs(5)).unwrap();
    let (method, _) = f
        .method(&reviewer, "Check the source before processing.")
        .await;
    f.store
        .set_skill_review(&owner, f.seat, true)
        .await
        .unwrap();
    assert!(f.replay(&reviewer, method).await);
    let (task, proposal) = f.approved(&runtime, "journaled").await;
    let lease = f.store.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), task);
    let Preparation::Dispatch(permit) = f.store.prepare_live(&lease, proposal).await.unwrap()
    else {
        panic!()
    };
    f.store
        .recheck_write_dispatch(&lease, &permit)
        .await
        .unwrap();
    f.store
        .add_membership(&f.admin, reviewer.id(), f.team, "member")
        .await
        .unwrap();
    assert!(
        f.store
            .recheck_write_dispatch(&lease, &permit)
            .await
            .is_err()
    );
    assert!(f.store.plan_live(&lease).await.is_err());
    assert!(
        f.store
            .pin_skill(
                &owner,
                f.seat,
                "check",
                SkillPin {
                    expected: Some(method),
                    version: None
                }
            )
            .await
            .is_err()
    );
    let attempt = permit.id();
    f.store
        .finish_live(&lease, *permit, ProviderResult::NotDispatched)
        .await
        .unwrap();
    let held = f.store.detail(&f.admin, task).await.unwrap();
    assert_eq!(held.task.state, "waiting");
    assert!(held.receipts.is_empty());
    let journal: (String, Vec<Uuid>) =
        sqlx::query_as("SELECT outcome,skill_versions FROM attempts WHERE id=$1")
            .bind(attempt)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(journal, ("rejected".into(), vec![method]));
    assert_eq!(f.writes.load(Ordering::SeqCst), 0);
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn interrupted_write_fences_rollback_until_readback_and_preserves_attribution(
    pool: sqlx::PgPool,
) {
    let visible = Arc::new(AtomicBool::new(false));
    let gate = Arc::new(ReceiptGate {
        readback_visible: Some(visible.clone()),
        ..Default::default()
    });
    let f = with_delayed_receipt(&pool, Some(gate.clone())).await;
    let (prior, _) = f.method(&f.admin, "Compare references.").await;
    let (current, _) = f.method(&f.admin, "Check references and dates.").await;
    f.store
        .set_skill_review(&f.admin, f.seat, true)
        .await
        .unwrap();
    assert!(f.replay(&f.admin, prior).await);
    assert!(f.replay(&f.admin, current).await);
    let runtime = Runtime::new(std::time::Duration::from_secs(20)).unwrap();
    let (task, proposal) = f.approved(&runtime, "crash").await;

    // Lose the executor after provider acceptance, before the response.
    tokio::select! {
        () = gate.accepted.notified() => (),
        result = runtime.step(&f.store, None) => panic!("dispatch ended early: {result:?}"),
        () = tokio::time::sleep(std::time::Duration::from_secs(20)) => panic!("provider was not called"),
    }
    gate.reply.notify_one();
    sqlx::query("UPDATE leases SET expires_at=clock_timestamp() WHERE task_id=$1")
        .bind(task)
        .execute(&pool)
        .await
        .unwrap();
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let worker = Runtime::new(std::time::Duration::from_secs(5)).unwrap();
    assert_eq!(store.sweep_expired().await.unwrap(), 1);
    assert_eq!(worker.step(&store, None).await.unwrap(), Step::Idle);
    let held = store.detail(&f.admin, task).await.unwrap();
    assert_eq!(held.task.state, "needs_reconciliation");
    assert!(held.receipts.is_empty());
    let attempt = held.result_check.unwrap().attempt_id;
    let restore = || {
        store.pin_skill(
            &f.admin,
            f.seat,
            "check",
            SkillPin {
                expected: Some(current),
                version: Some(prior),
            },
        )
    };
    assert!(restore().await.is_err());
    assert!(
        !worker
            .reconcile(&store, &f.admin, attempt, None)
            .await
            .unwrap()
    );
    assert!(restore().await.is_err());
    visible.store(true, Ordering::SeqCst);
    assert!(
        worker
            .reconcile(&store, &f.admin, attempt, None)
            .await
            .unwrap()
    );
    restore().await.unwrap();
    assert_eq!(
        worker.step(&store, None).await.unwrap(),
        Step::OutcomeReview { task_id: task }
    );
    let journal: Vec<(Uuid, Uuid, Vec<Uuid>, bool)> = sqlx::query_as(
        "SELECT a.id,a.model_id,a.skill_versions,r.verified FROM attempts a
         JOIN receipts r ON r.attempt_id=a.id WHERE a.proposal_id=$1",
    )
    .bind(proposal)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(journal, vec![(attempt, f.profile, vec![current], true)]);
    assert_eq!(f.writes.load(Ordering::SeqCst), 1);
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_receipt_after_source_withdrawal_keeps_the_original_attempt(pool: sqlx::PgPool) {
    let gate = Arc::<ReceiptGate>::default();
    let f = with_delayed_receipt(&pool, Some(gate.clone())).await;
    let owner = f.employee("owner").await;
    let reviewer = f.employee("reviewer").await;
    let runtime = Runtime::new(std::time::Duration::from_secs(20)).unwrap();
    let (method, note) = f
        .method(&reviewer, "Confirm the amount before posting.")
        .await;
    f.store
        .set_skill_review(&owner, f.seat, true)
        .await
        .unwrap();
    assert!(f.replay(&reviewer, method).await);
    let (task, proposal) = f.approved(&runtime, "delayed").await;
    let withdraw = async {
        gate.accepted.notified().await;
        f.store.revoke_feedback(&reviewer, note).await.unwrap();
        assert!(
            f.store
                .pin_skill(
                    &owner,
                    f.seat,
                    "check",
                    SkillPin {
                        expected: Some(method),
                        version: None
                    }
                )
                .await
                .is_err()
        );
        gate.reply.notify_one();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(25), async {
        tokio::join!(runtime.step(&f.store, None), withdraw)
    })
    .await
    .expect("the provider response must not hold a database lock");
    let Step::Verified {
        task_id,
        attempt_id,
    } = result.unwrap()
    else {
        panic!("confirmed receipt was lost")
    };
    assert_eq!(task_id, task);
    f.store
        .pin_skill(
            &owner,
            f.seat,
            "check",
            SkillPin {
                expected: Some(method),
                version: None,
            },
        )
        .await
        .unwrap();
    let row: (Uuid, Vec<Uuid>, bool) = sqlx::query_as(
        "SELECT a.proposal_id,a.skill_versions,r.verified
        FROM attempts a JOIN receipts r ON a.id=r.attempt_id WHERE a.id=$1",
    )
    .bind(attempt_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row, (proposal, vec![method], true));
    assert_eq!(
        runtime.step(&f.store, None).await.unwrap(),
        Step::OutcomeReview { task_id: task }
    );
    assert_eq!(f.writes.load(Ordering::SeqCst), 1);
    f.server.abort();
}
