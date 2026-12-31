use anyhow::{Context, ensure};
use chrono::{Duration, Utc};
use openemployee_store::{
    Correction, FeedbackScope, Handoff, Human, Step, Store, TaskView, TaskWait,
};
use serde_json::{Value, json};
use uuid::Uuid;

fn fixture(role: &str, id: &str, field: &str, value: &str) -> Value {
    json!({"resource":format!("demo/{role}/{id}"),"field":field,"value":value,"expected_revision":0})
}

async fn finish(store: &Store, admin: &Human, expected: &[TaskView]) -> anyhow::Result<Vec<Value>> {
    let mut reports = Vec::new();
    let mut pending = expected
        .iter()
        .map(|t| t.id)
        .collect::<std::collections::BTreeSet<_>>();
    let mut approved = std::collections::BTreeSet::new();
    // Queue order can change between approval and dispatch. Each expected
    // task may enter review once and must return its own verified receipt.
    while !pending.is_empty() || !approved.is_empty() {
        match store.fixture_step().await? {
            Step::AwaitingApproval { task_id } if pending.remove(&task_id) => {
                let review = store
                    .detail(admin, task_id)
                    .await?
                    .review
                    .context("fixture review missing")?;
                store.approve(admin, review.id, &review.digest).await?;
                approved.insert(task_id);
            }
            Step::Verified {
                task_id,
                attempt_id,
            } if approved.remove(&task_id) => {
                let detail = store.detail(admin, task_id).await?;
                ensure!(
                    detail.task.state == "done"
                        && detail
                            .receipts
                            .iter()
                            .any(|r| r.verified && r.attempt_id == attempt_id),
                    "the fixture did not retain the verified result"
                );
                reports.push(json!({"task":detail.task,"receipts":detail.receipts}));
            }
            Step::AwaitingApproval { .. } => anyhow::bail!("unexpected or repeated fixture review"),
            Step::Verified { .. } => anyhow::bail!("the fixture completed an unexpected task"),
            Step::Reconciliation { .. } => anyhow::bail!("the fixture needs reconciliation"),
            Step::Idle => anyhow::bail!("the fixture queue has no eligible task"),
            _ => anyhow::bail!("the fixture did not reach review or verification"),
        }
    }
    Ok(reports)
}

pub async fn run(store: &Store) -> anyhow::Result<Value> {
    let _guard = crate::demo::reserve(store).await?;
    let base = store.start_fixture_demo().await?;
    let admin = store.authenticate(&base.admin_token).await?;
    let [billing, success, ops] = base.seats[..] else {
        anyhow::bail!("reference seats are unavailable");
    };
    let run_id = Uuid::new_v4().simple().to_string();
    let mut proofs = Vec::new();

    let clear = store
        .submit(
            &admin,
            billing,
            "Match a clear invoice and remittance",
            fixture("billing", &run_id, "match", "verified"),
            &format!("{run_id}.match"),
        )
        .await?;
    proofs.extend(finish(store, &admin, &[clear]).await?);

    let routing = store
        .submit(
            &admin,
            billing,
            "Request an exception owner for missing details",
            fixture("billing", &run_id, "exception", "routed"),
            &format!("{run_id}.exception"),
        )
        .await?;
    let promise = store
        .create_commitment(
            &admin,
            routing.id,
            "Record the approval and missing remittance owner",
            Utc::now() + Duration::hours(3),
        )
        .await?;
    let customer = store
        .handoff(
            &admin,
            routing.id,
            Handoff {
                revision: routing.revision,
                destination: success,
                title: "Confirm account owner and dated follow-up".into(),
                shared_context: fixture(
                    "customer-success",
                    &run_id,
                    "next_step",
                    "owner and date confirmed",
                ),
                commitment_id: Some(promise.id),
            },
            &format!("{run_id}.handoff"),
        )
        .await?;
    proofs.extend(finish(store, &admin, &[routing, customer]).await?);
    store
        .fulfill_commitment(&admin, promise.id, promise.revision)
        .await?;

    let access = store
        .submit(
            &admin,
            ops,
            "Verify onboarding access after a delayed reply",
            fixture("operations", &run_id, "access", "verified"),
            &format!("{run_id}.access"),
        )
        .await?;
    let lease = store
        .claim()
        .await?
        .context("access task did not enter the queue")?;
    ensure!(
        lease.task_id() == access.id,
        "finish earlier fixture work before running this cycle"
    );
    let deadline: chrono::DateTime<Utc> =
        sqlx::query_scalar("SELECT clock_timestamp() + interval '180 milliseconds'")
            .fetch_one(store.postgres())
            .await?;
    store.wait_until(&lease, deadline).await?;
    // A slow commit can finish after the wake time. A probe claim would then
    // take the legitimate lease away from the fixture step that needs it.
    let Some(TaskWait::Scheduled { wake_on }) = store.detail(&admin, access.id).await?.wait else {
        anyhow::bail!("the reference task did not retain its scheduled wait");
    };
    ensure!(
        wake_on == deadline,
        "the reference task's checkpoint changed"
    );
    let now: chrono::DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(store.postgres())
        .await?;
    if let Ok(remaining) = (wake_on - now).to_std() {
        tokio::time::sleep(remaining).await;
    }
    proofs.extend(finish(store, &admin, &[access]).await?);

    let planned = store
        .submit(
            &admin,
            ops,
            "Confirm the updated start date",
            fixture("operations", &run_id, "start", "initial date"),
            &format!("{run_id}.date"),
        )
        .await?;
    let revised = store
        .revise(
            &admin,
            planned.id,
            planned.revision,
            "Confirm the revised start date",
            fixture("operations", &run_id, "start", "revised date verified"),
        )
        .await?;
    let Step::AwaitingApproval { task_id } = store.fixture_step().await? else {
        anyhow::bail!("the changed date did not reach review");
    };
    ensure!(task_id == revised.id, "unexpected review");
    let old = store
        .detail(&admin, revised.id)
        .await?
        .review
        .context("missing original review")?;
    store
        .correct(
            &admin,
            revised.id,
            Correction {
                revision: revised.revision,
                scope: FeedbackScope::Task,
                note: "Use the revised date agreed with the coordinator.".into(),
            },
        )
        .await?;
    ensure!(
        store.approve(&admin, old.id, &old.digest).await.is_err(),
        "old review survived a correction"
    );
    let corrected = store.detail(&admin, revised.id).await?.task;
    let standby = store.fixture_standby(&admin, ops).await?;
    store
        .transfer(&admin, corrected.id, standby, corrected.revision)
        .await?;
    proofs.extend(finish(store, &admin, &[corrected]).await?);

    Ok(json!({
        "verification":"deterministic_reference_cycle",
        "live_apps_tested":false,
        "whole_job_qualification":false,
        "roles":["billing","customer-success","operations"],
        "checks":["exact approval","cross-team handoff","linked commitment","durable wait",
                  "request revision","correction rejects stale approval","same-team standby takeover"],
        "commitment_id":promise.id,
        "proofs":proofs
    }))
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-platform"),
    any(
        not(feature = "ci-test-rest-knowledge"),
        feature = "ci-test-rest-workflows"
    )
))]
mod tests {
    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn overlapping_demo_and_fixture_poll_leave_the_running_queue_alone(pool: sqlx::PgPool) {
        let store = openemployee_store::Store::from_pool(pool.clone())
            .await
            .unwrap();
        let guard = crate::demo::reserve(&store).await.unwrap();
        let competing = super::run(&store).await.unwrap_err();
        assert!(competing.to_string().contains("fixture queue busy"));
        let competing = crate::demo::run(&store).await.unwrap_err();
        assert!(competing.to_string().contains("fixture queue busy"));
        let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(sessions, 0);

        let base = store.start_fixture_demo().await.unwrap();
        let owner = store.authenticate(&base.admin_token).await.unwrap();
        let queued = store
            .submit(
                &owner,
                base.seats[0],
                "Verify the invoice",
                super::fixture("billing", "overlap", "match", "verified"),
                "overlap",
            )
            .await
            .unwrap();
        assert_eq!(crate::demo::poll(&store).await.unwrap(), super::Step::Idle);
        assert_eq!(store.detail(&owner, queued.id).await.unwrap().task, queued);
        guard.rollback().await.unwrap();
        assert_eq!(
            crate::demo::poll(&store).await.unwrap(),
            super::Step::AwaitingApproval { task_id: queued.id }
        );
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn interrupted_demo_is_not_resubmitted_or_consumed_by_a_rerun(pool: sqlx::PgPool) {
        let store = openemployee_store::Store::from_pool(pool.clone())
            .await
            .unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let prior = store
            .submit(
                &admin,
                fixture.seats[2],
                "Private earlier work",
                super::fixture("operations", "previous", "access", "verified"),
                "prior-cycle",
            )
            .await
            .unwrap();
        let original = store.detail(&admin, prior.id).await.unwrap().task;
        for cycle in [true, false] {
            let error = if cycle {
                super::run(&store).await.unwrap_err()
            } else {
                crate::demo::run(&store).await.unwrap_err()
            };
            let counts: (i64, i64, i64, i64) = sqlx::query_as(
                "SELECT (SELECT count(*) FROM tasks),(SELECT count(*) FROM proposals),
                    (SELECT count(*) FROM sessions),(SELECT count(*) FROM leases)",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(
                counts,
                (1, 0, 1, 0),
                "an interrupted run must stay untouched"
            );
            assert_eq!(original, store.detail(&admin, prior.id).await.unwrap().task);
            assert!(error.to_string().contains("unfinished work"));
            assert!(!error.to_string().contains("Private earlier work"));
        }
        // Recovery must stay available even when starting more work is blocked.
        let recovery = store.seed_fixture().await.unwrap();
        let operator = store.authenticate(&recovery.admin_token).await.unwrap();
        store
            .cancel(&operator, prior.id, prior.revision)
            .await
            .unwrap();
        store
            .pause_seat(&operator, fixture.seats[0], true)
            .await
            .unwrap();
        let error = crate::demo::run(&store).await.unwrap_err();
        assert!(error.to_string().contains("reference seats unavailable"));
        store
            .pause_seat(&operator, fixture.seats[0], false)
            .await
            .unwrap();
        let report = super::run(&store).await.unwrap();
        assert_eq!(report["proofs"].as_array().unwrap().len(), 5);
        assert_eq!(
            store.detail(&operator, prior.id).await.unwrap().task.state,
            "canceled"
        );
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn cycle_completes_when_saving_the_wait_crosses_its_deadline(pool: sqlx::PgPool) {
        sqlx::raw_sql(
            "CREATE FUNCTION delay_fixture_wait() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN
               IF NEW.state='waiting' AND NEW.wake_on IS NOT NULL THEN
                 PERFORM pg_sleep(0.350);
               ELSIF OLD.state='waiting' AND OLD.wake_on IS NOT NULL AND NEW.state='queued' THEN
                 ASSERT NEW.updated_at >= OLD.wake_on, 'premature fixture release';
               END IF;
               RETURN NULL;
             END $$;
             CREATE TRIGGER delayed_save AFTER UPDATE OF state ON tasks
             FOR EACH ROW EXECUTE FUNCTION delay_fixture_wait();",
        )
        .execute(&pool)
        .await
        .unwrap();
        let store = openemployee_store::Store::from_pool(pool).await.unwrap();
        let report = super::run(&store).await.unwrap();
        assert_eq!(report["proofs"].as_array().unwrap().len(), 5);
        assert!(store.claim().await.unwrap().is_none());
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn cycle_rechecks_each_approval_when_another_task_takes_priority(pool: sqlx::PgPool) {
        sqlx::raw_sql(
            "CREATE FUNCTION queue_by_approval() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN
               NEW.ready_at = clock_timestamp();
               RETURN NEW;
             END $$;
             CREATE TRIGGER queue_by_approval BEFORE UPDATE OF state ON tasks
             FOR EACH ROW WHEN (OLD.state='waiting_approval' AND NEW.state='queued')
             EXECUTE FUNCTION queue_by_approval();",
        )
        .execute(&pool)
        .await
        .unwrap();
        let store = openemployee_store::Store::from_pool(pool.clone())
            .await
            .unwrap();
        let report = super::run(&store).await.unwrap();
        assert_eq!(report["proofs"].as_array().unwrap().len(), 5);
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT count(DISTINCT p.task_id),count(*),count(*) FILTER (WHERE r.verified)
             FROM approvals v JOIN proposals p ON p.id=v.proposal_id
             JOIN attempts a ON a.proposal_id=p.id JOIN receipts r ON r.attempt_id=a.id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(counts, (5, 5, 5));
        assert!(store.claim().await.unwrap().is_none());
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn cycle_covers_the_three_roles_and_keeps_verified_receipts(pool: sqlx::PgPool) {
        let store = openemployee_store::Store::from_pool(pool).await.unwrap();
        let report = super::run(&store).await.unwrap();
        let proofs = report["proofs"].as_array().unwrap();
        assert_eq!(proofs.len(), 5);
        assert!(
            proofs
                .iter()
                .all(|p| p["task"]["state"] == "done" && p["receipts"][0]["verified"] == true)
        );
    }
}
