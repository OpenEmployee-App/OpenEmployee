//! Apply-time decisions after admission and before a complete cohort commit.
use super::*;
use crate::delivery::tests::check_posture_receipts;
use openemployee_store::Step;

impl Fixture {
    async fn checkpoints(&self, id: Uuid, second: Checkpoint) {
        let mut db = self.pool.acquire().await.unwrap();
        let current = seats(&mut db, id).await.unwrap();
        assert_eq!(current[0].checkpoint, Checkpoint::Clear);
        assert_eq!(current[1].checkpoint, second);
    }

    fn applying(&self, id: Uuid) -> RequestBuilder {
        self.http
            .post(format!("{}/{id}/apply", self.url))
            .bearer_auth(&self.other)
    }

    async fn start_window(&mut self) {
        self.before = sqlx::query_scalar("SELECT max(seq) FROM history")
            .fetch_one(&self.pool)
            .await
            .unwrap();
    }

    async fn unchanged(&self, id: Uuid) {
        let current: Vec<(String, i64, Option<Uuid>)> = sqlx::query_as(
            "SELECT s.role_digest,s.policy_revision,r.applied_by
             FROM oe_role_rollouts r JOIN oe_role_rollout_seats c ON c.rollout_id=r.id
             JOIN seats s ON s.id=c.seat_id WHERE r.id=$1 ORDER BY s.id",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .unwrap();
        assert_eq!(current.len(), self.changes.len());
        for ((digest, revision, applied), change) in current.iter().zip(&self.changes) {
            assert_eq!(*digest, change["expected_digest"]);
            assert_eq!(*revision, change["expected_policy_revision"]);
            assert!(applied.is_none());
        }
        let leaked:i64=sqlx::query_scalar(
            "SELECT count(*) FROM history WHERE seq>$1 AND event IN ('seat.role_pinned','release.applied')"
        ).bind(self.before).fetch_one(&self.pool).await.unwrap();
        assert_eq!(leaked, 0);
    }

    async fn prepared(&self, index: usize) -> (Uuid, openemployee_store::PendingReview) {
        let seat: Uuid = serde_json::from_value(self.changes[index]["seat"].clone()).unwrap();
        let actor = self.core.authenticate(&self.admin).await.unwrap();
        let role: String = sqlx::query_scalar("SELECT role FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&self.pool)
            .await
            .unwrap();
        let task = self
            .core
            .submit(
                &actor,
                seat,
                "PRIVATE release fixture",
                json!({
                    "resource":format!("demo/{role}/rollout-check"),
                    "field":"status","value":"PRIVATE verified","expected_revision":0
                }),
                &format!("apply-{index}"),
            )
            .await
            .unwrap();
        assert_eq!(
            self.core.fixture_step().await.unwrap(),
            Step::AwaitingApproval { task_id: task.id }
        );
        let proposal = self
            .core
            .detail(&actor, task.id)
            .await
            .unwrap()
            .review
            .unwrap();
        (task.id, proposal)
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn leased_and_unresolved_work_hold_the_whole_cohort_until_readback(pool: PgPool) {
    let mut f = Fixture::new(pool).await;
    let id = created(f.stage(&f.changes)).await;
    let admin = f.core.authenticate(&f.admin).await.unwrap();
    let (first, held) = f.prepared(0).await;
    let (task, review) = f.prepared(1).await;
    f.core
        .approve(&admin, review.id, &review.digest)
        .await
        .unwrap();
    let lease = f.core.claim().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), task);
    f.checkpoints(id, Checkpoint::Busy).await;
    let worker: Uuid = sqlx::query_scalar(
        "SELECT s.principal_id FROM seats s JOIN tasks t ON s.id=t.seat_id WHERE t.id=$1",
    )
    .bind(task)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    f.start_window().await;
    refused(f.applying(id), StatusCode::CONFLICT).await;
    f.unchanged(id).await;
    let permit = f
        .core
        .prepare_fixture(&lease, review.id)
        .await
        .unwrap()
        .unwrap();
    let attempt = permit.attempt_id();
    f.checkpoints(id, Checkpoint::Reconcile).await;
    refused(f.applying(id), StatusCode::CONFLICT).await;
    f.unchanged(id).await;
    assert!(f.core.apply_fixture(&lease, &permit).await.unwrap());
    // Simulate a lost process after the external effect and before receipt.
    sqlx::query(
        "UPDATE leases SET expires_at=clock_timestamp()-interval '1 second' WHERE task_id=$1",
    )
    .bind(task)
    .execute(&f.pool)
    .await
    .unwrap();
    assert_eq!(f.core.sweep_expired().await.unwrap(), 1);
    f.checkpoints(id, Checkpoint::Reconcile).await;
    refused(f.applying(id), StatusCode::CONFLICT).await;
    f.unchanged(id).await;
    let pending = f.core.detail(&admin, first).await.unwrap().review.unwrap();
    assert_eq!((pending.id, pending.digest), (held.id, held.digest));
    assert!(f.core.reconcile_fixture(&admin, attempt).await.unwrap());
    f.checkpoints(id, Checkpoint::Clear).await;
    f.apply(id).await;
    f.apply(id).await;
    let verified = f.core.detail(&admin, task).await.unwrap();
    assert_eq!(verified.receipts.len(), 1);
    assert!(verified.receipts[0].verified);
    assert!(f.core.detail(&admin, first).await.unwrap().review.is_none());
    let (a, b) = (f.actor, f.second);
    let expected = [
        (b, None, "release.application_busy"),
        (worker, Some(task), "effect.dispatch_journaled"),
        (b, None, "release.application_unresolved"),
        (worker, Some(task), "lease.expired"),
        (b, None, "release.application_unresolved"),
        (a, Some(first), "admin.task_inspected"),
        (a, Some(task), "effect.verified"),
        (a, None, "seat.role_pinned"),
        (a, None, "seat.role_pinned"),
        (a, None, "release.applied"),
        (a, Some(task), "admin.task_inspected"),
        (a, Some(first), "admin.task_inspected"),
    ];
    let rows = f.events().await;
    assert_eq!(
        rows.iter()
            .map(|(actor, name, _)| (*actor, name.as_str()))
            .collect::<Vec<_>>(),
        expected.map(|(who, _, event)| (who, event))
    );
    for (_, event, details) in rows {
        if event.starts_with("release.application_") {
            assert_eq!(details, json!({}));
        }
    }
    check_posture_receipts(
        &f.pool,
        f.before,
        &expected,
        "release.application_unresolved",
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_later_pin_failure_and_then_policy_drift_never_invalidate_the_first_proposal(
    pool: PgPool,
) {
    let mut f = Fixture::new(pool).await;
    let id = created(f.stage(&f.changes)).await;
    let actor = f.core.authenticate(&f.admin).await.unwrap();
    let (first, pending) = f.prepared(0).await;
    let second: Uuid = serde_json::from_value(f.changes[1]["seat"].clone()).unwrap();
    // The last seat lacks the new version's replay evidence. A sequence
    // witnesses an earlier provisional pin even when its transaction aborts.
    sqlx::query("UPDATE seats SET mode='autonomous' WHERE id=$1")
        .bind(second)
        .execute(&f.pool)
        .await
        .unwrap();
    let current = seats(&mut f.pool.acquire().await.unwrap(), id)
        .await
        .unwrap();
    assert!(!current[0].replay_required);
    assert!(current[1].replay_required);
    sqlx::raw_sql(
        "CREATE SEQUENCE pin_probe;
        CREATE FUNCTION witness_pin() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN PERFORM nextval('pin_probe'); RETURN NEW; END $$;
        CREATE TRIGGER record_pin BEFORE INSERT ON oe_audit_evidence FOR EACH ROW
        WHEN (NEW.event='seat.role_pinned') EXECUTE FUNCTION witness_pin()",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    f.start_window().await;
    refused(f.applying(id), StatusCode::CONFLICT).await;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT is_called FROM pin_probe")
            .fetch_one(&f.pool)
            .await
            .unwrap()
    );
    f.unchanged(id).await;
    f.core.set_source_rules(&actor,second,serde_json::from_value(json!({
        "expected_revision":0,"rules":[{"id":"hold","source":"mail","mode":"flag","literal":"PRIVATE"}]
    })).unwrap()).await.unwrap();
    f.changes[1]["expected_policy_revision"] = json!(2);
    refused(f.applying(id), StatusCode::CONFLICT).await;
    f.unchanged(id).await;
    let original = f.core.detail(&actor, first).await.unwrap().review.unwrap();
    assert_eq!((original.id, original.digest), (pending.id, pending.digest));
    let (a, b) = (f.actor, f.second);
    let expected = [
        (b, None, "release.application_blocked"),
        (a, None, "content.rules_changed"),
        (b, None, "release.application_drifted"),
        (a, Some(first), "admin.task_inspected"),
    ];
    for (_, event, details) in f.events().await {
        if event.starts_with("release.application_") {
            assert_eq!(details, json!({}));
        }
    }
    check_posture_receipts(&f.pool, f.before, &expected, "release.application_drifted").await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expiry_or_projection_failure_supersedes_a_provisional_busy_record(pool: PgPool) {
    let mut f = Fixture::new(pool).await;
    let id = created(f.stage(&f.changes)).await;
    let actor = f.core.authenticate(&f.admin).await.unwrap();
    let second: Uuid = serde_json::from_value(f.changes[1]["seat"].clone()).unwrap();
    let task = f
        .core
        .submit(&actor, second, "PRIVATE held task", json!({}), "held")
        .await
        .unwrap();
    assert_eq!(f.core.claim().await.unwrap().unwrap().task_id(), task.id);
    f.start_window().await;
    sqlx::query(
        "ALTER TABLE oe_audit_evidence ADD CONSTRAINT fail_busy_read
         CHECK(event <> 'release.application_busy') NOT VALID",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    refused(f.applying(id), StatusCode::SERVICE_UNAVAILABLE).await;
    assert!(f.events().await.is_empty());
    f.unchanged(id).await;
    sqlx::raw_sql(
        "ALTER TABLE oe_audit_evidence DROP CONSTRAINT fail_busy_read;
        CREATE SEQUENCE busy_probe;
        CREATE FUNCTION delay_busy() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN PERFORM nextval('busy_probe');
            PERFORM pg_sleep_until((SELECT expires_at FROM oe_role_rollouts));
            RETURN NEW;
        END $$;
        CREATE TRIGGER await_busy BEFORE INSERT ON oe_audit_evidence FOR EACH ROW
        WHEN (NEW.event='release.application_busy') EXECUTE FUNCTION delay_busy()",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE oe_role_rollouts SET expires_at=clock_timestamp()+interval '3 seconds' WHERE id=$1",
    )
    .bind(id)
    .execute(&f.pool)
    .await
    .unwrap();
    refused(f.applying(id), StatusCode::CONFLICT).await;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT is_called FROM busy_probe")
            .fetch_one(&f.pool)
            .await
            .unwrap()
    );
    refused(f.applying(id), StatusCode::CONFLICT).await;
    f.unchanged(id).await;
    assert_eq!(
        f.events().await,
        [(f.second, "release.apply_denied".into(), json!({}))]
    );
}
