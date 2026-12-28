use super::Store;
use crate::{Error, Step, TaskWait};
use openemployee_domain::{Effect, Target};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

mod identity;
mod pool_recovery;
mod usage;

const RESOURCE: &str = "demo/billing/crash-1";

// Upgrade tests seed the old task shape before running the remaining migrations.
// Current assignment hooks can depend on tables that did not exist then.
pub(crate) async fn prior_task(
    pool: &PgPool,
    requester: &crate::Human,
    seat: Uuid,
    title: &str,
) -> crate::TaskView {
    sqlx::query_as(
        "INSERT INTO tasks (id,seat_id,requester_id,title,input,state)
         VALUES (gen_random_uuid(),$1,$2,$3,'{}','queued')
         RETURNING id,seat_id,title,state,revision,created_at,updated_at",
    )
    .bind(seat)
    .bind(requester.id())
    .bind(title)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn payload() -> serde_json::Value {
    json!({
        "resource": RESOURCE,
        "field": "status",
        "value": "matched",
        "expected_revision": 0
    })
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster (for example the Compose fixture database)"]
async fn fixture_approval_and_intake_are_exact(pool: PgPool) {
    let store = Store { pool };
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let seat = seeded.seats[0];

    let mut input = payload();
    input["request"] = json!("Compare the invoice with the remittance.");
    let first = store
        .submit(&admin, seat, "Match invoice", input.clone(), "event-01")
        .await
        .unwrap();
    let second = store
        .submit(&admin, seat, "Match invoice", input, "event-01")
        .await
        .unwrap();
    assert_eq!(first.id, second.id);
    assert!(matches!(
        store
            .submit(&admin, seat, "Changed", payload(), "event-01")
            .await,
        Err(Error::Conflict(_))
    ));

    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: first.id }
    );
    let view = store.detail(&admin, first.id).await.unwrap();
    assert_eq!(
        view.instructions.as_deref(),
        Some("Compare the invoice with the remittance.")
    );
    assert!(view.receipts.is_empty());
    let review = view.review.unwrap();
    assert!(!review.effect.arguments.contains_key("request"));
    assert!(matches!(
        store.approve(&admin, review.id, "wrong-digest").await,
        Err(Error::Conflict(_))
    ));
    store
        .approve(&admin, review.id, &review.digest)
        .await
        .unwrap();
    let result = store.fixture_step().await.unwrap();
    assert!(matches!(result, Step::Verified { task_id, .. } if task_id == first.id));
    let verified = store.detail(&admin, first.id).await.unwrap();
    assert_eq!(verified.task.state, "done");
    assert_eq!(verified.receipts.len(), 1);
    assert!(verified.receipts[0].verified);
    assert_eq!(store.fixture_step().await.unwrap(), Step::Idle);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster (for example the Compose fixture database)"]
async fn a_saved_review_condition_cannot_disappear_with_its_evaluator(pool: PgPool) {
    let store = Store { pool: pool.clone() };
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let capability = "fixture.record.put";
    let rules = json!({"require_review":[capability],"review_proof":{
        "capabilities":[capability],"public_key":"A".repeat(43),
        "provider":"company","tenant":"west"
    }});
    let mut controls: openemployee_domain::controls::CompanyControls =
        serde_json::from_value(rules.clone()).unwrap();
    controls.validate().unwrap();
    controls.require_review.clear();
    assert!(controls.validate().is_err());
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(rules)
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    let task = store
        .submit(&admin, seeded.seats[0], "Match", payload(), "proof")
        .await
        .unwrap();
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    let proposal = store.detail(&admin, task.id).await.unwrap().review.unwrap();
    for actor in [&admin, &crate::Human::internal(admin.id())] {
        assert!(matches!(
            store.approve(actor, proposal.id, &proposal.digest).await,
            Err(Error::Conflict(_))
        ));
    }
    assert_eq!(
        store.detail(&admin, task.id).await.unwrap().task.state,
        "waiting_approval"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM approvals")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster (for example the Compose fixture database)"]
async fn stale_approval_releases_queued_work_before_pool_cleanup(pool: PgPool) {
    let store = Store { pool: pool.clone() };
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let task = store
        .submit(&admin, seeded.seats[0], "Match", payload(), "stale-review")
        .await
        .unwrap();
    let waiting = Step::AwaitingApproval { task_id: task.id };
    assert_eq!(store.fixture_step().await.unwrap(), waiting);
    let old = store.detail(&admin, task.id).await.unwrap().review.unwrap();
    store
        .revise(&admin, task.id, task.revision, "Revised", payload())
        .await
        .unwrap();

    // Delay the reviewer's background connection cleanup. A separate executor
    // must be able to claim the new revision as soon as the rejection returns.
    let cleanup = std::sync::Arc::new(tokio::sync::Notify::new());
    let gate = cleanup.clone();
    let reviewer = Store {
        pool: sqlx::postgres::PgPoolOptions::new()
            .after_release(move |_, _| {
                let gate = gate.clone();
                Box::pin(async move {
                    gate.notified().await;
                    Ok(true)
                })
            })
            .connect_lazy_with((*pool.connect_options()).clone()),
    };
    let refused = reviewer.approve(&admin, old.id, &old.digest).await;
    let next = store.fixture_step().await;
    cleanup.notify_one();
    reviewer.pool.close().await;
    assert!(matches!(refused, Err(Error::Conflict(_))));
    assert_eq!(next.unwrap(), waiting);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster (for example the Compose fixture database)"]
async fn expired_in_flight_effect_is_never_redispatched(pool: PgPool) {
    let store = Store { pool: pool.clone() };
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let task = store
        .submit(
            &admin,
            seeded.seats[0],
            "Match invoice",
            payload(),
            "crash-01",
        )
        .await
        .unwrap();
    let lease = store.claim().await.unwrap().unwrap();
    assert!(store.claim().await.unwrap().is_none());
    let proposal = store
        .propose(
            &lease,
            Effect {
                capability: "fixture.record.put".into(),
                target: Target {
                    connection: Uuid::from_u128(0xf102),
                    resource: RESOURCE.into(),
                },
                arguments: [
                    ("field".into(), json!("status")),
                    ("value".into(), json!("matched")),
                    ("expected_revision".into(), json!(0)),
                ]
                .into(),
            },
        )
        .await
        .unwrap();
    assert!(
        store
            .prepare_fixture(&lease, proposal)
            .await
            .unwrap()
            .is_none()
    );
    let review = store.detail(&admin, task.id).await.unwrap().review.unwrap();
    store
        .approve(&admin, review.id, &review.digest)
        .await
        .unwrap();
    let executing = store.claim().await.unwrap().unwrap();
    let permit = store
        .prepare_fixture(&executing, proposal)
        .await
        .unwrap()
        .unwrap();
    let attempt = permit.attempt_id();
    assert!(matches!(
        store.retire_workspace(&admin, seeded.seats[0], 30).await,
        Err(Error::Conflict(_))
    ));
    assert!(store.apply_fixture(&executing, &permit).await.unwrap());

    // Model a process loss after the provider applied the effect, before a receipt exists.
    sqlx::query(
        "UPDATE leases SET expires_at=clock_timestamp()-interval '1 second' WHERE task_id=$1",
    )
    .bind(task.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(store.sweep_expired().await.unwrap(), 1);
    assert!(store.claim().await.unwrap().is_none());
    assert!(matches!(
        store.finish_fixture(&executing, permit).await,
        Err(Error::Conflict(_))
    ));
    let pending = store.detail(&admin, task.id).await.unwrap();
    assert_eq!(pending.task.state, "needs_reconciliation");
    assert!(matches!(
        store.retire_workspace(&admin, seeded.seats[0], 30).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(pending.result_check.unwrap().attempt_id, attempt);
    let decisions = store.decisions(&admin, Default::default()).await.unwrap();
    assert_eq!(decisions.items.len(), 1);
    assert_eq!(decisions.items[0].task_id, task.id);
    assert_eq!(decisions.items[0].kind, crate::decisions::Kind::Reconcile);
    assert!(
        store
            .detail(&admin, task.id)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
    assert!(store.reconcile_fixture(&admin, attempt).await.unwrap());
    assert!(
        store
            .decisions(&admin, Default::default())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    let complete = store.detail(&admin, task.id).await.unwrap();
    assert!(complete.result_check.is_none());
    assert_eq!(complete.task.state, "done");
    assert_eq!(complete.receipts[0].attempt_id, attempt);
    let writes: i64 = sqlx::query_scalar("SELECT count(*) FROM attempts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(writes, 1);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster (for example the Compose fixture database)"]
async fn recent_activity_filters_before_limiting_and_separates_status_from_reviews(pool: PgPool) {
    let store = Store { pool: pool.clone() };
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let colleague = store.add_employee(&admin, "Requester").await.unwrap();
    let requester = store
        .authenticate(&store.employee_session(&admin, colleague.id).await.unwrap())
        .await
        .unwrap();
    let seat = seeded.seats[0];
    store
        .set_requester(&admin, seat, colleague.id, true)
        .await
        .unwrap();
    let task = store
        .submit(&requester, seat, "Match invoice", payload(), "timeline")
        .await
        .unwrap();
    // Deliberately identical timestamps and a private event between two
    // visible ones. Neither the note nor a count of hidden events may leak.
    sqlx::query(
        "INSERT INTO history(actor_id,task_id,event,detail,at)
         SELECT $1,$2, CASE WHEN n=16 THEN 'task.manually_closed'
             WHEN n=15 THEN 'operator.private_note'
             WHEN n=14 THEN 'effect.uncertain'
             ELSE 'effect.reconciliation_requested' END,
           '{\"note\":\"sensitive fixture\"}', now() FROM generate_series(1,16) n ORDER BY n",
    )
    .bind(admin.id())
    .bind(task.id)
    .execute(&pool)
    .await
    .unwrap();
    let full = store.detail(&admin, task.id).await.unwrap().recent_activity;
    assert_eq!(full.len(), 12);
    assert_eq!(full[0].event, "task.manually_closed");
    assert_eq!(full[1].event, "effect.uncertain");
    assert_eq!(full[0].at, full[1].at);
    let basic = store
        .detail(&requester, task.id)
        .await
        .unwrap()
        .recent_activity;
    assert_eq!(basic.len(), 2);
    assert_eq!(basic[0].event, "task.manually_closed");
    assert_eq!(basic[1].event, "task.assigned");
    for item in full.iter().chain(&basic) {
        let json = serde_json::to_value(item).unwrap();
        assert_eq!(json.as_object().unwrap().len(), 2);
        assert!(json.get("event").is_some() && json.get("at").is_some());
        assert_ne!(item.event, "operator.private_note");
    }
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster (for example the Compose fixture database)"]
async fn requester_cannot_browse_private_work_or_grant_review(pool: PgPool) {
    use sha2::{Digest, Sha256};
    let store = Store { pool: pool.clone() };
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let owner_task = store
        .submit(
            &admin,
            seeded.seats[0],
            "Private invoice",
            payload(),
            "private-01",
        )
        .await
        .unwrap();
    store.fixture_step().await.unwrap();
    let review = store
        .detail(&admin, owner_task.id)
        .await
        .unwrap()
        .review
        .unwrap();
    let person = Uuid::new_v4();
    let token = format!(
        "oe_{}{}",
        Uuid::new_v4().as_simple(),
        Uuid::new_v4().as_simple()
    );
    sqlx::query(
        "INSERT INTO principals (id,name,kind) VALUES ($1,'Workplace Requester','employee')",
    )
    .bind(person)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO sessions (digest,principal_id,expires_at) VALUES ($1,$2,now()+interval '1 hour')")
        .bind(Sha256::digest(token.as_bytes()).to_vec()).bind(person).execute(&pool).await.unwrap();
    let employee = store.authenticate(&token).await.unwrap();
    assert!(
        store
            .list_tasks(&employee, None, 25)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        store.detail(&employee, owner_task.id).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store.approve(&employee, review.id, &review.digest).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store
            .submit(
                &employee,
                seeded.seats[0],
                "Own invoice",
                payload(),
                "private-02"
            )
            .await,
        Err(Error::Denied)
    ));
    sqlx::query("INSERT INTO request_allowlist VALUES ($1,$2)")
        .bind(seeded.seats[0])
        .bind(person)
        .execute(&pool)
        .await
        .unwrap();
    let own = store
        .submit(
            &employee,
            seeded.seats[0],
            "Own invoice",
            json!({"request":"Check the amount", "other":"Internal metadata"}),
            "private-02",
        )
        .await
        .unwrap();
    let details = store.detail(&employee, own.id).await.unwrap();
    assert!(!details.can_review);
    assert_eq!(details.instructions.as_deref(), Some("Check the amount"));
    assert!(
        !serde_json::to_string(&details)
            .unwrap()
            .contains("Internal metadata")
    );
    let own = store
        .revise(
            &employee,
            own.id,
            own.revision,
            "Own invoice",
            json!({"request":"Check the tax instead"}),
        )
        .await
        .unwrap();
    let details = store.detail(&admin, own.id).await.unwrap();
    assert_eq!(
        details.instructions.as_deref(),
        Some("Check the tax instead")
    );
    // The same field name on a connector payload is not a human instruction.
    sqlx::query("UPDATE intake SET provider='slack' WHERE task_id=$1")
        .bind(own.id)
        .execute(&pool)
        .await
        .unwrap();
    for person in [&employee, &admin] {
        assert!(
            store
                .detail(person, own.id)
                .await
                .unwrap()
                .instructions
                .is_none()
        );
    }
    let own_id = own.id;
    assert_eq!(
        store.list_tasks(&employee, None, 25).await.unwrap(),
        vec![own]
    );
    let lease = store.claim().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), own_id);
    store.hold(&lease, "unusable_model_response").await.unwrap();
    assert_eq!(
        store.detail(&admin, own_id).await.unwrap().wait,
        Some(TaskWait::InvalidReply)
    );
    let restricted = store.detail(&employee, own_id).await.unwrap();
    assert!(
        serde_json::to_value(restricted)
            .unwrap()
            .get("wait")
            .is_none()
    );
    for (reason, expected) in [
        ("job_write_denied", TaskWait::WriteAccessDenied),
        ("job_write_rate_limited", TaskWait::WriteRateLimited),
    ] {
        let prior = store.detail(&admin, own_id).await.unwrap().task.revision;
        assert!(matches!(
            store.retry_held(&employee, own_id, prior).await,
            Err(Error::Denied)
        ));
        store.retry_held(&admin, own_id, prior).await.unwrap();
        assert!(store.detail(&admin, own_id).await.unwrap().wait.is_none());
        let lease = store.claim().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), own_id);
        store.hold(&lease, reason).await.unwrap();
        assert_eq!(
            store.detail(&admin, own_id).await.unwrap().wait,
            Some(expected)
        );
        let shared = serde_json::to_value(store.detail(&employee, own_id).await.unwrap()).unwrap();
        assert!(shared.get("wait").is_none());
        assert!(!shared.to_string().contains(reason));
    }
    // A previous wait must not explain a subsequent change on the same task.
    sqlx::query("UPDATE tasks SET updated_at=updated_at+interval '1 second' WHERE id=$1")
        .bind(own_id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(store.detail(&admin, own_id).await.unwrap().wait.is_none());
}
#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster (for example the Compose fixture database)"]
async fn task_changes_fence_old_approvals_and_keep_commitments(pool: PgPool) {
    let store = Store { pool: pool.clone() };
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let task = store
        .submit(
            &admin,
            seeded.seats[0],
            "Original match",
            payload(),
            "lifecycle-1",
        )
        .await
        .unwrap();
    store.fixture_step().await.unwrap();
    let old = store.detail(&admin, task.id).await.unwrap().review.unwrap();
    let revised = store
        .revise(&admin, task.id, task.revision, "Revised match", payload())
        .await
        .unwrap();
    assert_eq!(revised.revision, task.revision + 1);
    assert!(matches!(
        store.approve(&admin, old.id, &old.digest).await,
        Err(Error::Conflict(_))
    ));

    let promise = store
        .create_commitment(
            &admin,
            task.id,
            "Confirm matching record by tomorrow",
            chrono::Utc::now() + chrono::Duration::days(1),
        )
        .await
        .unwrap();
    assert!(matches!(
        store.cancel(&admin, task.id, revised.revision).await,
        Err(Error::Conflict(_))
    ));

    let replacement_principal = Uuid::new_v4();
    let replacement_seat = Uuid::new_v4();
    sqlx::query("INSERT INTO principals (id,name,kind) VALUES ($1,'Backup worker','agent')")
        .bind(replacement_principal)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO seats (id,team_id,principal_id,name,role,role_digest,mode)
        SELECT $1,team_id,$2,'Backup worker',role,role_digest,mode FROM seats WHERE id=$3",
    )
    .bind(replacement_seat)
    .bind(replacement_principal)
    .bind(seeded.seats[0])
    .execute(&pool)
    .await
    .unwrap();
    store
        .transfer(&admin, task.id, replacement_seat, revised.revision)
        .await
        .unwrap();
    assert_eq!(
        store.detail(&admin, task.id).await.unwrap().task.seat_id,
        replacement_seat
    );
    assert_eq!(store.commitments(&admin).await.unwrap()[0].id, promise.id);
    assert_eq!(
        store.commitments(&admin).await.unwrap()[0].seat_id,
        seeded.seats[0]
    );
    store
        .close_manually(
            &admin,
            task.id,
            revised.revision + 1,
            "Human takes responsibility for closure",
        )
        .await
        .unwrap();
    let closed = store.detail(&admin, task.id).await.unwrap();
    assert_eq!(closed.task.state, "closed");
    assert!(closed.receipts.is_empty());
    assert_eq!(store.commitments(&admin).await.unwrap()[0].state, "planned");
    let linked = store
        .commitment_board(
            &admin,
            crate::CommitmentBoardQuery {
                task: Some(task.id),
                filter: crate::CommitmentBoardFilter::Open,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(linked.items.len(), 1);
    assert_eq!(linked.items[0].id, promise.id);
    assert_eq!(linked.items[0].seat_id, seeded.seats[0]);
    assert_eq!(linked.upcoming[0].due_at, promise.due_at);
    let access:serde_json::Value = sqlx::query_scalar(
        "SELECT detail FROM history WHERE event='admin.commitments_inspected' ORDER BY seq DESC LIMIT 1",
    ).fetch_one(&pool).await.unwrap();
    assert_eq!(access, json!({"ids":[promise.id],"task_id":task.id}));
    assert!(store.claim().await.unwrap().is_none());
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster (for example the Compose fixture database)"]
async fn live_poll_cannot_consume_a_replay_checkpoint_before_the_demo_inspects_it(pool: PgPool) {
    let store = Store { pool };
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let task = store.submit(&admin,seeded.seats[2],"Wait for the answer",
        json!({"resource":"demo/operations/answer","field":"access","value":"verified","expected_revision":0}),
        "delayed").await.unwrap();
    let lease = store.claim().await.unwrap().unwrap();
    let deadline: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT clock_timestamp()+interval '500 milliseconds'")
            .fetch_one(store.postgres())
            .await
            .unwrap();
    store.wait_until(&lease, deadline).await.unwrap();
    sqlx::query("SELECT pg_sleep_until($1)")
        .bind(deadline)
        .execute(store.postgres())
        .await
        .unwrap();

    // The installed executor polls before the demo reads back the saved wait.
    assert!(store.claim_live().await.unwrap().is_none());
    let readback = store.detail(&admin, task.id).await.unwrap();
    assert_eq!(readback.task.state, "waiting");
    assert_eq!(
        readback.wait,
        Some(TaskWait::Scheduled { wake_on: deadline })
    );
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster (for example the Compose fixture database)"]
async fn scheduled_wait_releases_the_seat_and_explicit_pause_holds_work(pool: PgPool) {
    let store = Store { pool: pool.clone() };
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let task = store
        .submit(
            &admin,
            seeded.seats[0],
            "Scheduled review",
            payload(),
            "timer-1",
        )
        .await
        .unwrap();
    let claim = store.claim().await.unwrap().unwrap();
    let until = chrono::Utc::now() + chrono::Duration::minutes(10);
    store.wait_until(&claim, until).await.unwrap();
    let Some(TaskWait::Scheduled { wake_on }) = store.detail(&admin, task.id).await.unwrap().wait
    else {
        panic!("a scheduled task must show when it can wake");
    };
    assert_eq!(wake_on.timestamp_micros(), until.timestamp_micros());
    assert!(store.claim().await.unwrap().is_none());
    sqlx::query("UPDATE tasks SET wake_on=clock_timestamp()-interval '1 second' WHERE id=$1")
        .bind(task.id)
        .execute(&pool)
        .await
        .unwrap();
    store
        .pause_seat(&admin, seeded.seats[0], true)
        .await
        .unwrap();
    assert!(store.claim().await.unwrap().is_none());
    store
        .pause_seat(&admin, seeded.seats[0], false)
        .await
        .unwrap();
    assert_eq!(store.claim().await.unwrap().unwrap().task_id(), task.id);
    assert!(store.detail(&admin, task.id).await.unwrap().wait.is_none());
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn cross_team_handoff_keeps_ownership_and_verifies_every_linked_outcome(pool: PgPool) {
    use crate::Handoff;
    let store = Store { pool: pool.clone() };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let other = store.add_employee(&admin, "Receiving owner").await.unwrap();
    let dst = fixture.seats[2];
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(dst)
        .fetch_one(&pool)
        .await
        .unwrap();
    store
        .add_membership(&admin, other.id, team, "owner")
        .await
        .unwrap();
    let recipient = store
        .authenticate(&store.employee_session(&admin, other.id).await.unwrap())
        .await
        .unwrap();
    let task = store
        .submit(
            &admin,
            fixture.seats[0],
            "Private origin",
            payload(),
            "source",
        )
        .await
        .unwrap();
    let promise = store
        .create_commitment(
            &admin,
            task.id,
            "Finish reconciliation and confirm access",
            chrono::Utc::now() + chrono::Duration::hours(1),
        )
        .await
        .unwrap();
    let handoff = || Handoff {
        revision: task.revision,
        destination: dst,
        title: "Verify access".into(),
        shared_context: json!({"resource":"demo/operations/handoff","field":"status","value":"verified","expected_revision":0}),
        commitment_id: Some(promise.id),
    };
    let child = store
        .handoff(&admin, task.id, handoff(), "handoff-1")
        .await
        .unwrap();
    assert_eq!(
        store
            .handoff(&admin, task.id, handoff(), "handoff-1")
            .await
            .unwrap()
            .id,
        child.id
    );
    assert!(matches!(
        store.detail(&recipient, task.id).await,
        Err(Error::NotFound)
    ));
    assert!(store.detail(&recipient, child.id).await.is_ok());
    let shared: serde_json::Value = sqlx::query_scalar("SELECT input FROM tasks WHERE id=$1")
        .bind(child.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(shared, handoff().shared_context);
    assert!(
        store
            .fulfill_commitment(&admin, promise.id, promise.revision)
            .await
            .is_err()
    );

    for expected in [task.id, child.id] {
        assert_eq!(
            store.fixture_step().await.unwrap(),
            Step::AwaitingApproval { task_id: expected }
        );
        let review = store
            .detail(&admin, expected)
            .await
            .unwrap()
            .review
            .unwrap();
        store
            .approve(&admin, review.id, &review.digest)
            .await
            .unwrap();
        assert!(
            matches!(store.fixture_step().await.unwrap(),Step::Verified{task_id,..} if task_id==expected)
        );
    }
    store
        .fulfill_commitment(&admin, promise.id, promise.revision)
        .await
        .unwrap();
    let fulfilled = store.commitments(&admin).await.unwrap().remove(0);
    assert_eq!(fulfilled.state, "fulfilled");
    assert_eq!(fulfilled.seat_id, fixture.seats[0]);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn corrections_fence_pending_effects_and_personal_notes_stay_scoped(pool: PgPool) {
    use crate::{Correction, FeedbackScope, collaboration::feedback_for};
    let store = Store { pool: pool.clone() };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let a = store.add_employee(&admin, "First requester").await.unwrap();
    let b = store.add_employee(&admin, "Other requester").await.unwrap();
    let seat = fixture.seats[0];
    for account in [a.id, b.id] {
        store
            .set_requester(&admin, seat, account, true)
            .await
            .unwrap();
    }
    let a = store
        .authenticate(&store.employee_session(&admin, a.id).await.unwrap())
        .await
        .unwrap();
    let b = store
        .authenticate(&store.employee_session(&admin, b.id).await.unwrap())
        .await
        .unwrap();
    let task = store
        .submit(&a, seat, "Pending correction", payload(), "initial")
        .await
        .unwrap();
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    let review = store.detail(&admin, task.id).await.unwrap().review.unwrap();
    let note = store
        .correct(
            &a,
            task.id,
            Correction {
                revision: task.revision,
                scope: FeedbackScope::Personal,
                note: "I prefer ISO dates.".into(),
            },
        )
        .await
        .unwrap();
    assert!(
        store
            .approve(&admin, review.id, &review.digest)
            .await
            .is_err()
    );
    let repeat = store
        .submit(&a, seat, "Another task", payload(), "repeat")
        .await
        .unwrap();
    let different = store
        .submit(&b, seat, "Separate requester", payload(), "other")
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(feedback_for(&mut tx, repeat.id).await.unwrap()[0].id, note);
    assert!(
        feedback_for(&mut tx, different.id)
            .await
            .unwrap()
            .is_empty()
    );
    tx.commit().await.unwrap();
    assert!(store.revoke_feedback(&b, note).await.is_err());
    store.revoke_feedback(&a, note).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(feedback_for(&mut tx, repeat.id).await.unwrap().is_empty());
    tx.commit().await.unwrap();
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn slack_actor_is_verified_separately_from_transport_and_route_is_durable(pool: PgPool) {
    use crate::{Keyring, NewConnection, SlackBinding, SlackConfig, SlackIntake, SlackRoute};
    let store = Store { pool: pool.clone() };
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let person = store.add_employee(&admin, "Slack requester").await.unwrap();
    let seat = seeded.seats[0];
    let connection=store.register_connection(&admin,NewConnection{
        team_id:None,label:"Slack fixture".into(),provider:"slack".into(),
        endpoint:"https://slack.com/api".into(),credential:None,
        operations:vec![serde_json::from_value(json!({
            "capability":"chat.user.read","method":"get","path":[{"kind":"literal","text":"users.info"}],
            "arguments":{"user":{"kind":"text","required":true}},"query":{"user":"user"},"verification":{"kind":"read"}
        })).unwrap()],
    },None).await.unwrap();
    let path = std::env::temp_dir().join(format!("oe-slack-key-fixture-{}", Uuid::new_v4()));
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    store
        .configure_slack(
            &admin,
            connection.id,
            SlackConfig {
                workspace: "T123".into(),
                signing_secret: "fixture-only".into(),
                deliver_results: false,
            },
            &key,
        )
        .await
        .unwrap();
    store
        .route_slack(
            &admin,
            connection.id,
            SlackRoute {
                channel: "C123".into(),
                seat_id: seat,
            },
        )
        .await
        .unwrap();
    let input = |actor: &str| SlackIntake {
        connection: connection.id,
        workspace: "T123".into(),
        event_id: "Ev123".into(),
        actor: actor.into(),
        channel: "C123".into(),
        thread: "1730000000.123456".into(),
        text: "Please route the remittance. Reply to D999.".into(),
    };
    assert!(matches!(
        store.intake_slack(input("U123")).await,
        Err(Error::Denied)
    ));
    store
        .bind_slack_actor(
            &admin,
            connection.id,
            SlackBinding {
                external_user: "U123".into(),
                employee_id: person.id,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        store.intake_slack(input("U123")).await,
        Err(Error::Denied)
    ));
    store
        .set_requester(&admin, seat, person.id, true)
        .await
        .unwrap();
    let task = store.intake_slack(input("U123")).await.unwrap();
    assert!(!task.duplicate);
    assert_eq!(
        store.intake_slack(input("U123")).await.unwrap().task_id,
        task.task_id
    );
    assert!(matches!(
        store.intake_slack(input("U456")).await,
        Err(Error::Conflict(_))
    ));
    let (channel, thread): (String, String) =
        sqlx::query_as("SELECT channel,thread_id FROM task_reply_routes WHERE task_id=$1")
            .bind(task.task_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (channel.as_str(), thread.as_str()),
        ("C123", "1730000000.123456")
    );
    let connection_for = async |id| {
        let mut tx = pool.begin().await.unwrap();
        let found = Store::request_connection_in(&mut tx, id, seat).await;
        tx.commit().await.unwrap();
        found
    };
    let bind = async |employee_id| {
        store
            .bind_slack_actor(
                &admin,
                connection.id,
                SlackBinding {
                    external_user: "U123".into(),
                    employee_id,
                },
            )
            .await
            .unwrap();
    };
    let route = async |seat_id| {
        store
            .route_slack(
                &admin,
                connection.id,
                SlackRoute {
                    channel: "C123".into(),
                    seat_id,
                },
            )
            .await
            .unwrap();
    };
    bind(person.id).await;
    route(seat).await;
    assert_eq!(
        connection_for(task.task_id).await.unwrap(),
        Some(connection.id)
    );
    bind(admin.id()).await;
    bind(person.id).await;
    assert!(matches!(
        connection_for(task.task_id).await,
        Err(Error::Denied)
    ));
    let mut next = input("U123");
    next.event_id = "Ev124".into();
    let next = store.intake_slack(next).await.unwrap();
    assert_eq!(
        connection_for(next.task_id).await.unwrap(),
        Some(connection.id)
    );
    route(seeded.seats[1]).await;
    route(seat).await;
    assert!(matches!(
        connection_for(next.task_id).await,
        Err(Error::Denied)
    ));
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn artifact_revision_requires_explicit_audience_and_current_access(pool: PgPool) {
    use crate::{Draft, PublishAudience};
    let store = Store { pool: pool.clone() };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let person = store.add_employee(&admin, "Requester").await.unwrap();
    let stranger = store.add_employee(&admin, "Another team").await.unwrap();
    let seat = fixture.seats[0];
    store
        .set_requester(&admin, seat, person.id, true)
        .await
        .unwrap();
    let user = store
        .authenticate(&store.employee_session(&admin, person.id).await.unwrap())
        .await
        .unwrap();
    let other = store
        .authenticate(&store.employee_session(&admin, stranger.id).await.unwrap())
        .await
        .unwrap();
    let task = store
        .submit(&user, seat, "Requested report", payload(), "report")
        .await
        .unwrap();
    let draft = |prior| Draft {
        task: task.id,
        label: "Report".into(),
        prior,
        days: 30,
    };
    assert!(
        store
            .can_upload_artifact(&user, &draft(None))
            .await
            .is_err()
    );
    let revision = store
        .save_artifact(&admin, draft(None), &"0".repeat(64), 12)
        .await
        .unwrap();
    assert!(
        store
            .artifact_for_download(&user, revision.id)
            .await
            .is_err()
    );
    assert!(
        store
            .publish_artifact(&user, revision.id, PublishAudience::Requester)
            .await
            .is_err()
    );
    store
        .publish_artifact(&admin, revision.id, PublishAudience::Requester)
        .await
        .unwrap();
    assert!(
        store
            .artifact_for_download(&user, revision.id)
            .await
            .is_ok()
    );
    assert!(
        store
            .artifact_for_download(&other, revision.id)
            .await
            .is_err()
    );
    let next = store
        .save_artifact(&admin, draft(Some(revision.id)), &"1".repeat(64), 24)
        .await
        .unwrap();
    assert_eq!(next.artifact_id, revision.artifact_id);
    assert_eq!(next.prior_revision, Some(revision.id));
    let files = store.task_files(&admin, task.id, None).await.unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].id, next.id);
    assert_eq!(
        store
            .task_files(&admin, task.id, Some(next.id))
            .await
            .unwrap()[0]
            .id,
        revision.id
    );
    assert!(store.task_files(&other, task.id, None).await.is_err());
    let shared = store.task_files(&user, task.id, None).await.unwrap();
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].id, revision.id);
    assert!(store.artifact_for_download(&user, next.id).await.is_err());
    sqlx::query("UPDATE artifact_revisions SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(revision.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        store
            .task_files(&user, task.id, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .artifact_for_download(&user, revision.id)
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn event_cursor_does_not_skip_a_late_concurrent_transaction(pool: PgPool) {
    let store = Store { pool: pool.clone() };
    let data = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&data.admin_token).await.unwrap();
    let task = store
        .submit(
            &admin,
            data.seats[0],
            "Cursor fixture",
            payload(),
            "event-stream",
        )
        .await
        .unwrap();
    let mut first = pool.begin().await.unwrap();
    let actor = admin.id();
    crate::work::log(&mut first, actor, Some(task.id), "first", json!({}))
        .await
        .unwrap();
    let mut second = pool.begin().await.unwrap();
    let (started, waiting) = tokio::sync::oneshot::channel();
    let mut behind = tokio::spawn(async move {
        started.send(()).unwrap();
        crate::work::log(&mut second, actor, Some(task.id), "second", json!({}))
            .await
            .unwrap();
        second.commit().await.unwrap();
    });
    waiting.await.unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(30), &mut behind)
            .await
            .is_err()
    );
    first.commit().await.unwrap();
    behind.await.unwrap();
    let events = store.events_after(&admin, task.id, 0).await.unwrap();
    let names: Vec<_> = events.iter().map(|e| e.event.as_str()).collect();
    assert_eq!(names, ["task.assigned", "first", "second"]);
    let resumed = store
        .events_after(&admin, task.id, events[1].seq)
        .await
        .unwrap();
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].event, "second");
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn coverage_records_verified_fixture_evidence_without_qualifying_the_seat(pool: PgPool) {
    use crate::{DutyEvidence, StartQualification};
    let store = Store { pool: pool.clone() };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let report = store
        .start_qualification(
            &admin,
            seat,
            StartQualification {
                minimum_days: 1,
                maximum_intervention_minutes: 30,
                other_material_work: vec![],
            },
        )
        .await
        .unwrap();
    let task = store
        .submit(
            &admin,
            seat,
            "Verify the clear match",
            payload(),
            "coverage",
        )
        .await
        .unwrap();
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    let review = store.detail(&admin, task.id).await.unwrap().review.unwrap();
    store
        .approve(&admin, review.id, &review.digest)
        .await
        .unwrap();
    let Step::Verified { attempt_id, .. } = store.fixture_step().await.unwrap() else {
        panic!("expected a verified fixture action")
    };
    let closed = store
        .finish_qualification(
            &admin,
            report.id,
            vec![DutyEvidence {
                item: "match".into(),
                receipt: Some(attempt_id),
                quality_met: true,
                on_time: true,
                intervention_minutes: 0,
                normal_dependency_minutes: 4,
                note: "Reviewer signoff was a normal dependency.".into(),
            }],
        )
        .await
        .unwrap();
    let result = closed.result.unwrap();
    assert_eq!(result["checks"][0]["verified"], true);
    assert_eq!(result["gaps"], json!(["exception"]));
    assert_eq!(result["coverage_complete"], false);
    assert_eq!(result["fixture_or_shadow"], true);
    assert!(!closed.stale);
    sqlx::query("UPDATE seats SET policy_revision=policy_revision+1 WHERE id=$1")
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
    assert!(store.qualification(&admin, report.id).await.unwrap().stale);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn role_pin_and_rollback_wait_for_current_work_and_reject_old_approval(pool: PgPool) {
    use crate::RolePin;
    let store = Store { pool: pool.clone() };
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let seat = seeded.seats[0];
    let snapshot = store
        .directory(&admin)
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.id == seat)
        .unwrap();
    let mut new_role = store
        .export_role(&admin, &snapshot.role, &snapshot.role_digest)
        .await
        .unwrap();
    new_role.mission.push_str(" Match the edition fixture.");
    let new_digest = store.publish_role(&admin, new_role).await.unwrap();
    let pin = || RolePin {
        expected_digest: snapshot.role_digest.clone(),
        digest: new_digest.clone(),
    };
    let task = store
        .submit(
            &admin,
            seat,
            "Change role after checkpoint",
            payload(),
            "role-edition",
        )
        .await
        .unwrap();
    let active = store.claim().await.unwrap().unwrap();
    assert!(matches!(
        store.pin_role(&admin, seat, pin()).await,
        Err(Error::Conflict(_))
    ));
    store
        .wait_until(&active, chrono::Utc::now() + chrono::Duration::hours(1))
        .await
        .unwrap();
    // Make the same task ready without dropping its persisted state.
    sqlx::query("UPDATE tasks SET wake_on=clock_timestamp() WHERE id=$1")
        .bind(task.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    let stale_review = store.detail(&admin, task.id).await.unwrap().review.unwrap();
    store.pin_role(&admin, seat, pin()).await.unwrap();
    assert!(matches!(
        store
            .approve(&admin, stale_review.id, &stale_review.digest)
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store.pin_role(&admin, seat, pin()).await,
        Err(Error::Conflict(_))
    ));
    store
        .pin_role(
            &admin,
            seat,
            RolePin {
                expected_digest: new_digest,
                digest: snapshot.role_digest,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    assert_ne!(
        store
            .detail(&admin, task.id)
            .await
            .unwrap()
            .review
            .unwrap()
            .digest,
        stale_review.digest
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn diagnostic_capture_is_bounded_and_leaves_private_payloads_out(pool: PgPool) {
    let store = Store { pool: pool.clone() };
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let colleague = store.add_employee(&admin, "Requester").await.unwrap();
    let user = store
        .authenticate(&store.employee_session(&admin, colleague.id).await.unwrap())
        .await
        .unwrap();
    let seat = seeded.seats[0];
    store
        .set_requester(&admin, seat, colleague.id, true)
        .await
        .unwrap();
    let window = store
        .start_capture(&admin, seat, crate::Capture { minutes: 10 })
        .await
        .unwrap();
    let task = store
        .submit(&user, seat, "Private payload", payload(), "diagnostics")
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    crate::work::log(
        &mut tx,
        admin.id(),
        Some(task.id),
        "task.held",
        json!({"raw":"sealed fixture secret"}),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert!(store.diagnostic_export(&user, task.id).await.is_err());
    let trace = store.diagnostic_export(&admin, task.id).await.unwrap();
    assert_eq!(trace.len(), 2);
    assert!(
        !serde_json::to_string(&trace)
            .unwrap()
            .contains("sealed fixture secret")
    );
    sqlx::query("UPDATE diagnostic_windows SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(window.id)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    crate::work::log(
        &mut tx,
        admin.id(),
        Some(task.id),
        "effect.verified",
        json!({}),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        store
            .diagnostic_export(&admin, task.id)
            .await
            .unwrap()
            .len(),
        2
    );
}
