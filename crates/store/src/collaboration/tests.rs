use super::*;
use crate::{CommitmentView, Step};
use chrono::{Duration, Utc};
use sqlx::PgPool;

struct Case {
    store: Store,
    admin: Human,
    task: TaskView,
    helper: Uuid,
    alternate: Uuid,
}

impl Case {
    async fn new(pool: PgPool) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let task = store
            .submit(
                &admin,
                fixture.seats[0],
                "Private invoice investigation",
                json!({"resource":"demo/billing/origin","field":"status","value":"approved",
                "expected_revision":0, "request":"Private instructions for Billing"}),
                "origin",
            )
            .await
            .unwrap();
        Self {
            store,
            admin,
            task,
            helper: fixture.seats[2],
            alternate: fixture.seats[1],
        }
    }

    fn request(&self, commitment_id: Option<Uuid>) -> Handoff {
        Handoff {
            revision: self.task.revision,
            destination: self.helper,
            title: "Verify access".into(),
            shared_context: json!({"resource":"demo/operations/help","field":"status","value":"verified","expected_revision":0}),
            commitment_id,
        }
    }

    async fn promise(&self) -> CommitmentView {
        self.store
            .create_commitment(
                &self.admin,
                self.task.id,
                "Check the invoice and verify access",
                Utc::now() + Duration::hours(2),
            )
            .await
            .unwrap()
    }

    async fn approve_next(&self, id: Uuid) -> Uuid {
        assert_eq!(
            self.store.fixture_step().await.unwrap(),
            Step::AwaitingApproval { task_id: id }
        );
        let proposal = self
            .store
            .detail(&self.admin, id)
            .await
            .unwrap()
            .review
            .unwrap();
        self.store
            .approve(&self.admin, proposal.id, &proposal.digest)
            .await
            .unwrap();
        proposal.id
    }

    async fn check_parent_held(&self, store: &Store) {
        let task = &self.task;
        let detail = store.detail(&self.admin, task.id).await.unwrap();
        assert!(detail.request_actions.is_none());
        assert_eq!(detail.task.revision, task.revision);
        assert_eq!(detail.task.state, "waiting_approval");
        let next = crate::FollowUp {
            revision: task.revision,
            seat_id: task.seat_id,
            title: "Dispute".into(),
            instructions: "Recheck the access result".into(),
            conflicting_evidence: true,
        };
        assert!(matches!(
            store.follow_up(&self.admin, task.id, next, "dispute").await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            store
                .close_manually(&self.admin, task.id, task.revision, "Stop")
                .await,
            Err(Error::Conflict(_))
        ));
        let correction = Correction {
            revision: task.revision,
            scope: FeedbackScope::Task,
            note: "Check another account".into(),
        };
        assert!(matches!(
            store.correct(&self.admin, task.id, correction).await,
            Err(Error::Conflict(_))
        ));
        assert!(
            store
                .detail(&self.admin, task.id)
                .await
                .unwrap()
                .review
                .is_some()
        );
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_handoff_is_a_durable_consequence_even_without_a_promise(pool: PgPool) {
    let c = Case::new(pool).await;
    let (one, two) = tokio::join!(
        c.store.handoff(&c.admin, c.task.id, c.request(None), "one"),
        c.store.handoff(&c.admin, c.task.id, c.request(None), "two")
    );
    let (child, key) = match (one, two) {
        (Ok(child), Err(Error::Conflict(_))) => (child, "one"),
        (Err(Error::Conflict(_)), Ok(child)) => (child, "two"),
        other => panic!("expected one child, got {other:?}"),
    };
    let restored = Store::from_pool(c.store.postgres().clone()).await.unwrap();
    assert_eq!(
        restored
            .handoff(&c.admin, c.task.id, c.request(None), key)
            .await
            .unwrap()
            .id,
        child.id
    );
    assert!(matches!(
        restored.cancel(&c.admin, c.task.id, 1).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        restored
            .revise(&c.admin, c.task.id, 1, "Discard and start again", json!({}))
            .await,
        Err(Error::Conflict(_))
    ));
    let inputs: Vec<Value> = sqlx::query_scalar("SELECT input FROM tasks WHERE parent_id=$1")
        .bind(c.task.id)
        .fetch_all(restored.postgres())
        .await
        .unwrap();
    assert_eq!(inputs, [c.request(None).shared_context]);
    assert_eq!(
        restored.detail(&c.admin, c.task.id).await.unwrap().task,
        c.task
    );
    assert_eq!(
        restored.detail(&c.admin, child.id).await.unwrap().task,
        child
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn concurrent_cancellation_cannot_orphan_delegated_work(pool: PgPool) {
    let c = Case::new(pool).await;
    let (handoff, cancel) = tokio::join!(
        c.store
            .handoff(&c.admin, c.task.id, c.request(None), "concurrent"),
        c.store.cancel(&c.admin, c.task.id, c.task.revision)
    );
    let pending = c
        .store
        .detail(&c.admin, c.task.id)
        .await
        .unwrap()
        .task
        .state;
    let children: i64 = sqlx::query_scalar("SELECT count(*) FROM tasks WHERE parent_id=$1")
        .bind(c.task.id)
        .fetch_one(c.store.postgres())
        .await
        .unwrap();
    match (handoff, cancel) {
        (Err(Error::Conflict(_)), Ok(())) => {
            assert_eq!((pending.as_str(), children), ("canceled", 0))
        }
        (Ok(_), Err(Error::Conflict(_))) => assert_eq!((pending.as_str(), children), ("queued", 1)),
        other => panic!("handoff and cancellation must serialize: {other:?}"),
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn failed_takeover_keeps_the_original_lease_when_the_target_lacks_scope(pool: PgPool) {
    let c = Case::new(pool).await;
    let standby = c
        .store
        .fixture_standby(&c.admin, c.task.seat_id)
        .await
        .unwrap();
    let proposal = c.approve_next(c.task.id).await;
    let lease = c.store.claim().await.unwrap().unwrap();
    sqlx::query("UPDATE grants SET grant_spec=jsonb_set(grant_spec,'{resource}',to_jsonb('demo/billing/unrelated'::text)) WHERE seat_id=$1")
        .bind(standby).execute(c.store.postgres()).await.unwrap();
    assert!(matches!(
        c.store
            .transfer(&c.admin, c.task.id, standby, c.task.revision)
            .await,
        Err(Error::Denied)
    ));
    let origin = c.store.detail(&c.admin, c.task.id).await.unwrap().task;
    assert_eq!(origin.seat_id, c.task.seat_id);
    assert_eq!(origin.revision, c.task.revision);
    let permit = c
        .store
        .prepare_fixture(&lease, proposal)
        .await
        .unwrap()
        .unwrap();
    assert!(c.store.apply_fixture(&lease, &permit).await.unwrap());
    assert!(matches!(
        c.store.finish_fixture(&lease, permit).await.unwrap(),
        Step::Verified { .. }
    ));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn takeover_never_swaps_or_exposes_a_restricted_pinned_model(pool: PgPool) {
    use openemployee_domain::integrations::{DataRule, ModelProfile};
    let c = Case::new(pool).await;
    let standby = c
        .store
        .fixture_standby(&c.admin, c.task.seat_id)
        .await
        .unwrap();
    let profile = c
        .store
        .register_model(
            &c.admin,
            crate::RegisterModel {
                profile: ModelProfile {
                    label: "Restricted".into(),
                    endpoint: "http://127.0.0.1:8811".into(),
                    model: "fixture".into(),
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: false,
                    max_call_micros: Some(0),
                    data: DataRule::AllAuthorized,
                    teams: Default::default(),
                    seats: [c.task.seat_id].into(),
                },
                credential: None,
            },
            None,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE tasks SET pinned_model=$2 WHERE id=$1")
        .bind(c.task.id)
        .bind(profile.id)
        .execute(c.store.postgres())
        .await
        .unwrap();
    assert!(matches!(
        c.store
            .transfer(&c.admin, c.task.id, standby, c.task.revision)
            .await,
        Err(Error::Denied)
    ));
    let original = c.store.detail(&c.admin, c.task.id).await.unwrap();
    assert_eq!(original.task, c.task);
    assert_eq!(original.pinned_model, Some(profile.id));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn takeover_fences_old_review_and_keeps_the_original_promise_open_for_help(pool: PgPool) {
    let mut c = Case::new(pool).await;
    let promise = c.promise().await;
    let old = c.approve_next(c.task.id).await;
    let lease = c.store.claim().await.unwrap().unwrap();
    let standby = c
        .store
        .fixture_standby(&c.admin, c.task.seat_id)
        .await
        .unwrap();
    c.store
        .transfer(&c.admin, c.task.id, standby, c.task.revision)
        .await
        .unwrap();
    assert!(c.store.prepare_fixture(&lease, old).await.is_err());
    c.task = c.store.detail(&c.admin, c.task.id).await.unwrap().task;
    assert_eq!(c.task.seat_id, standby);
    let child = c
        .store
        .handoff(
            &c.admin,
            c.task.id,
            c.request(Some(promise.id)),
            "after-transfer",
        )
        .await
        .unwrap();
    assert_eq!(child.seat_id, c.helper);
    // The source reviewer can link this obligation; the helper team cannot
    // use its link to distribute the original owner's promise again.
    let foreign = Handoff {
        revision: child.revision,
        destination: c.alternate,
        ..c.request(Some(promise.id))
    };
    assert!(matches!(
        c.store
            .handoff(&c.admin, child.id, foreign, "outside-owner")
            .await,
        Err(Error::Denied)
    ));
    let reviewed = c.approve_next(c.task.id).await;
    assert_ne!(old, reviewed);
    assert!(
        matches!(c.store.fixture_step().await.unwrap(),Step::Verified{task_id,..} if task_id==c.task.id)
    );
    assert!(
        c.store
            .fulfill_commitment(&c.admin, promise.id, promise.revision)
            .await
            .is_err()
    );
    c.approve_next(child.id).await;
    assert!(
        matches!(c.store.fixture_step().await.unwrap(),Step::Verified{task_id,..} if task_id==child.id)
    );
    c.store
        .fulfill_commitment(&c.admin, promise.id, promise.revision)
        .await
        .unwrap();
    let completed = c.store.commitments(&c.admin).await.unwrap().remove(0);
    assert_eq!(completed.seat_id, promise.seat_id);
    assert_eq!(completed.state, "fulfilled");
    assert_eq!(completed.id, promise.id);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn takeover_cannot_duplicate_open_help_for_the_same_promise(pool: PgPool) {
    let mut c = Case::new(pool).await;
    let promise = c.promise().await;
    let original = c.request(Some(promise.id));
    let child = c
        .store
        .handoff(&c.admin, c.task.id, c.request(Some(promise.id)), "first")
        .await
        .unwrap();
    let standby = c
        .store
        .fixture_standby(&c.admin, c.task.seat_id)
        .await
        .unwrap();
    c.store
        .transfer(&c.admin, c.task.id, standby, c.task.revision)
        .await
        .unwrap();
    c.task = c.store.detail(&c.admin, c.task.id).await.unwrap().task;
    assert_eq!(c.task.seat_id, standby);
    assert_eq!(
        c.store
            .handoff(&c.admin, c.task.id, original, "first")
            .await
            .unwrap(),
        child
    );
    assert!(matches!(
        c.store
            .handoff(
                &c.admin,
                c.task.id,
                c.request(Some(promise.id)),
                "after-transfer"
            )
            .await,
        Err(Error::Conflict(_))
    ));

    let open = c.store.commitments(&c.admin).await.unwrap().remove(0);
    assert_eq!(open.id, promise.id);
    assert_eq!(open.seat_id, promise.seat_id);
    assert_eq!(open.due_at, promise.due_at);
    assert_eq!(open.state, "planned");
    assert_eq!(
        c.store.detail(&c.admin, child.id).await.unwrap().task,
        child
    );
    // Completing the replacement's part cannot settle the helper's work.
    c.store.pause_seat(&c.admin, c.helper, true).await.unwrap();
    c.approve_next(c.task.id).await;
    assert!(matches!(
        c.store.fixture_step().await.unwrap(),
        Step::Verified { task_id, .. } if task_id == c.task.id
    ));
    assert!(matches!(
        c.store
            .fulfill_commitment(&c.admin, promise.id, promise.revision)
            .await,
        Err(Error::Conflict(_))
    ));
    c.store.pause_seat(&c.admin, c.helper, false).await.unwrap();
    c.approve_next(child.id).await;
    assert!(matches!(
        c.store.fixture_step().await.unwrap(),
        Step::Verified { task_id, .. } if task_id == child.id
    ));
    c.store
        .fulfill_commitment(&c.admin, promise.id, promise.revision)
        .await
        .unwrap();
    assert_eq!(c.store.fixture_step().await.unwrap(), Step::Idle);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn transferred_help_stays_distinct_from_a_new_request_to_the_original_helper(pool: PgPool) {
    let mut c = Case::new(pool).await;
    let child = c
        .store
        .handoff(&c.admin, c.task.id, c.request(None), "first")
        .await
        .unwrap();
    // The helper's own obligation isn't part of the sending team's request.
    let separate = c
        .store
        .create_commitment(
            &c.admin,
            child.id,
            "Send the access report",
            Utc::now() + Duration::hours(1),
        )
        .await
        .unwrap();
    for task in [&child, &c.task] {
        let target = c
            .store
            .fixture_standby(&c.admin, task.seat_id)
            .await
            .unwrap();
        c.store
            .transfer(&c.admin, task.id, target, task.revision)
            .await
            .unwrap();
    }
    c.task = c.store.detail(&c.admin, c.task.id).await.unwrap().task;
    let open = c.store.commitments(&c.admin).await.unwrap().remove(0);
    assert_eq!((open.id, open.seat_id), (separate.id, c.helper));
    assert!(matches!(
        c.store
            .handoff(&c.admin, c.task.id, c.request(None), "repeat")
            .await,
        Err(Error::Conflict(_))
    ));
    let mut distinct = c.request(None);
    distinct.shared_context["resource"] = json!("demo/operations/different");
    let next = c
        .store
        .handoff(&c.admin, c.task.id, distinct, "distinct")
        .await
        .unwrap();
    assert_eq!(next.seat_id, c.helper);
    assert_ne!(next.id, child.id);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn uncertain_child_holds_takeover_and_repeat_handoff_until_its_original_receipt(
    pool: PgPool,
) {
    let c = Case::new(pool).await;
    let promise = c.promise().await;
    let standby = c
        .store
        .fixture_standby(&c.admin, c.task.seat_id)
        .await
        .unwrap();
    let child = c
        .store
        .handoff(&c.admin, c.task.id, c.request(Some(promise.id)), "original")
        .await
        .unwrap();
    assert_eq!(
        c.store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: c.task.id }
    );
    let proposal = c.approve_next(child.id).await;
    let executing = c.store.claim().await.unwrap().unwrap();
    let permit = c
        .store
        .prepare_fixture(&executing, proposal)
        .await
        .unwrap()
        .unwrap();
    let attempt = permit.attempt_id();
    assert!(c.store.apply_fixture(&executing, &permit).await.unwrap());
    c.check_parent_held(&c.store).await;
    assert!(matches!(
        c.store
            .transfer(&c.admin, c.task.id, standby, c.task.revision)
            .await,
        Err(Error::Conflict(_))
    ));
    // The provider has applied the change; crash before persisting the receipt.
    sqlx::query(
        "UPDATE leases SET expires_at=clock_timestamp()-interval '1 second' WHERE task_id=$1",
    )
    .bind(child.id)
    .execute(c.store.postgres())
    .await
    .unwrap();
    let restarted = Store::from_pool(c.store.postgres().clone()).await.unwrap();
    assert_eq!(restarted.sweep_expired().await.unwrap(), 1);
    assert_eq!(
        restarted
            .detail(&c.admin, child.id)
            .await
            .unwrap()
            .task
            .state,
        "needs_reconciliation"
    );
    assert!(restarted.finish_fixture(&executing, permit).await.is_err());
    c.check_parent_held(&restarted).await;
    assert_eq!(
        restarted
            .handoff(&c.admin, c.task.id, c.request(Some(promise.id)), "original")
            .await
            .unwrap()
            .id,
        child.id
    );
    let replacement = Handoff {
        destination: c.alternate,
        title: "Ask a replacement to verify access".into(),
        ..c.request(Some(promise.id))
    };
    assert!(matches!(
        restarted
            .handoff(&c.admin, c.task.id, replacement, "repeat")
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        restarted
            .transfer(&c.admin, c.task.id, standby, c.task.revision)
            .await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(restarted.fixture_step().await.unwrap(), Step::Idle);
    assert!(
        restarted
            .fulfill_commitment(&c.admin, promise.id, promise.revision)
            .await
            .is_err()
    );
    assert!(
        restarted
            .reconcile_fixture(&c.admin, attempt)
            .await
            .unwrap()
    );
    let restored = restarted
        .detail(&c.admin, c.task.id)
        .await
        .unwrap()
        .request_actions
        .unwrap();
    assert!(restored.close && restored.follow_up && !restored.cancel && !restored.edit);
    assert!(restored.links.is_empty());
    restarted
        .transfer(&c.admin, c.task.id, standby, c.task.revision)
        .await
        .unwrap();
    let receipt = restarted.detail(&c.admin, child.id).await.unwrap();
    assert_eq!(receipt.receipts.len(), 1);
    assert_eq!(receipt.receipts[0].attempt_id, attempt);
    assert_eq!(receipt.task.seat_id, c.helper);
    let prior = restarted.commitments(&c.admin).await.unwrap().remove(0);
    assert_eq!(prior.state, "planned");
    assert_eq!(prior.seat_id, promise.seat_id);
    let writes: i64 = sqlx::query_scalar("SELECT count(*) FROM attempts")
        .fetch_one(restarted.postgres())
        .await
        .unwrap();
    assert_eq!(writes, 1);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn handoff_checks_both_seats_and_keeps_replay_out_of_live_work(pool: PgPool) {
    let c = Case::new(pool).await;
    let handoff = || {
        c.store
            .handoff(&c.admin, c.task.id, c.request(None), "scope")
    };
    for seat in [c.helper, c.task.seat_id] {
        c.store.pause_seat(&c.admin, seat, true).await.unwrap();
        assert!(matches!(handoff().await, Err(Error::Denied)));
        c.store.pause_seat(&c.admin, seat, false).await.unwrap();
    }
    let standby = c
        .store
        .fixture_standby(&c.admin, c.task.seat_id)
        .await
        .unwrap();
    sqlx::query("UPDATE seats SET mode='supervised' WHERE id=ANY($1)")
        .bind(&[standby, c.helper][..])
        .execute(c.store.postgres())
        .await
        .unwrap();
    assert!(matches!(handoff().await, Err(Error::Denied)));
    assert!(matches!(
        c.store
            .transfer(&c.admin, c.task.id, standby, c.task.revision)
            .await,
        Err(Error::Denied)
    ));
    assert_eq!(
        c.store.detail(&c.admin, c.task.id).await.unwrap().task,
        c.task
    );
    assert!(
        c.store
            .cancel(&c.admin, c.task.id, c.task.revision)
            .await
            .is_ok()
    );
}
