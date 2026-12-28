use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_fresh_check_for_another_sign_in_cannot_bridge_an_expired_device_window(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let actor = f.store.authenticate(&f.token).await.unwrap();
    let task = f.store.submit(&actor, f.seat, "Check remittance", json!({
        "resource":"demo/billing/expired", "field":"status", "value":"verified","expected_revision":0
    }), "expired-device").await.unwrap().id;
    let waiting = Step::AwaitingApproval { task_id: task };
    assert_eq!(f.store.fixture_step().await.unwrap(), waiting);
    let review = f.store.detail(&actor, task).await.unwrap().review.unwrap();
    let approve = || f.store.approve(&actor, review.id, &review.digest);
    let first = f.context(&f.token).await;
    let other = f.context(&f.other).await;
    f.send(&first, "compliant").await;
    let before: i64 = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    approve().await.unwrap();
    let mut short = f.signal(&other, "compliant");
    let cutoff = Utc::now() + Duration::seconds(3);
    short["expires_at"] = json!(cutoff);
    assert_eq!(f.deliver(f.envelope(&short)).await, StatusCode::NO_CONTENT);
    assert!(f.context(&f.token).await["valid_until"].is_string());
    sqlx::query(
        "SELECT pg_sleep(greatest(0,extract(epoch FROM $1::timestamptz-clock_timestamp())))",
    )
    .bind(cutoff)
    .execute(&pool)
    .await
    .unwrap();
    assert!(f.context(&f.token).await["valid_until"].is_null());
    f.send(&other, "compliant").await;
    assert!(f.context(&f.other).await["valid_until"].is_string());
    assert_eq!(f.store.fixture_step().await.unwrap(), waiting);
    assert!(
        f.context(&f.token).await["valid_until"].is_null(),
        "renewal restored a different sign-in"
    );
    assert!(approve().await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    f.send(&first, "compliant").await;
    assert_eq!(
        f.store
            .detail(&actor, task)
            .await
            .unwrap()
            .review
            .unwrap()
            .digest,
        review.digest
    );
    approve().await.unwrap();
    assert!(
        matches!(f.store.fixture_step().await.unwrap(), Step::Verified {task_id,..} if task_id==task)
    );
    assert_eq!(
        f.store.detail(&actor, task).await.unwrap().receipts.len(),
        1
    );
    let reporter = proof_audit::only_reporter(&pool).await;
    let worker = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
        .bind(f.seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_ne!(reporter, actor.id());
    assert_ne!(json!(reporter), other["actor"]);
    let task = Some(task);
    crate::delivery::tests::check_posture_receipts(
        &pool,
        before,
        &[
            (actor.id(), task, "effect.approved"),
            (reporter, None, "posture.renewed_after_lapse"),
            (worker, task, "task.claimed"),
            (worker, task, "effect.waiting_approval"),
            (actor.id(), task, "admin.task_inspected"),
            (actor.id(), task, "effect.approved"),
            (worker, task, "task.claimed"),
            (worker, task, "effect.dispatch_journaled"),
            (worker, task, "effect.verified"),
            (actor.id(), task, "admin.task_inspected"),
        ],
        "posture.renewed_after_lapse",
    )
    .await;
}

// Delay only the short report. It must pass admission and reach the actual
// observation insert before the database clock crosses its signed deadline.
async fn expire_during_recording(f: &Fixture, context: &Value, verdict: &str) {
    sqlx::raw_sql(
        "CREATE FUNCTION delay_observation() RETURNS trigger LANGUAGE plpgsql AS $$
         DECLARE cutoff timestamptz;
         BEGIN
           SELECT expires_at INTO cutoff FROM oe_review_devices WHERE id=NEW.device_id;
           IF cutoff <= clock_timestamp() THEN RAISE EXCEPTION 'expired before journal'; END IF;
           PERFORM pg_sleep(extract(epoch FROM cutoff-clock_timestamp())+0.01);
           RETURN NEW;
         END $$;
         CREATE TRIGGER delay_observation BEFORE INSERT ON oe_review_observations
         FOR EACH ROW EXECUTE FUNCTION delay_observation()",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    let mut report = f.signal(context, verdict);
    report["expires_at"] = json!(Utc::now() + Duration::seconds(2));
    if verdict != "compliant" {
        report["challenge"] = Value::Null;
        report["actor"] = Value::Null;
    }
    assert_eq!(f.deliver(f.envelope(&report)).await, STALE);
    sqlx::query("DROP TRIGGER delay_observation ON oe_review_observations")
        .execute(&f.pool)
        .await
        .unwrap();
    let current = f.context(&f.token).await;
    assert!(
        current["valid_until"].is_null(),
        "an older check became eligible again"
    );
    assert_eq!(f.deliver(f.envelope(&report)).await, STALE);
    let record: (String, String) = sqlx::query_as(
        "SELECT verdict,disposition FROM oe_review_observations ORDER BY received_at DESC LIMIT 1",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(record, (verdict.to_owned(), "containment_only".into()));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn delayed_warning_does_not_restore_a_previously_approved_write(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let actor = f.store.authenticate(&f.token).await.unwrap();
    let task = f.store.submit(&actor,f.seat,"Compare receipt",json!({
        "resource":"demo/billing/delayed","field":"status","value":"checked","expected_revision":0
    }),"delayed-check").await.unwrap();
    let waiting = Step::AwaitingApproval { task_id: task.id };
    assert_eq!(f.store.fixture_step().await.unwrap(), waiting);
    let review = f
        .store
        .detail(&actor, task.id)
        .await
        .unwrap()
        .review
        .unwrap();
    let approve = || f.store.approve(&actor, review.id, &review.digest);
    let initial = f.context(&f.token).await;
    f.send(&initial, "compliant").await;
    approve().await.unwrap();
    expire_during_recording(&f, &initial, "quarantined").await;
    assert_eq!(f.context(&f.token).await["on_hold"], true);
    assert_eq!(f.store.fixture_step().await.unwrap(), waiting);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    let denied = f.inspect().await;
    assert_eq!(denied["items"][0]["can_release"], false);
    let id: Uuid = serde_json::from_value(denied["items"][0]["id"].clone()).unwrap();
    let revision = denied["items"][0]["revision"].as_i64().unwrap();
    f.send(&initial, "compliant").await;
    f.attempt(&f.other, (id, revision), STALE).await;
    f.attempt(&f.other, (id, revision + 1), StatusCode::NO_CONTENT)
        .await;
    assert!(approve().await.is_err());
    let fresh = f.context(&f.token).await;
    f.send(&fresh, "compliant").await;
    approve().await.unwrap();
    assert!(
        matches!(f.store.fixture_step().await.unwrap(),Step::Verified{task_id,..} if task_id==task.id)
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expired_shorter_check_requires_new_device_evidence(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let original = f.context(&f.token).await;
    let other = f.context(&f.other).await;
    f.send(&other, "compliant").await;
    f.send(&original, "compliant").await;
    assert!(f.context(&f.other).await["valid_until"].is_string());
    expire_during_recording(&f, &original, "compliant").await;
    assert_eq!(f.context(&f.token).await["on_hold"], false);
    f.send(&original, "compliant").await;
    assert!(f.context(&f.token).await["valid_until"].is_string());
    assert!(f.context(&f.other).await["valid_until"].is_null());
    f.send(&other, "compliant").await;
    assert!(f.context(&f.other).await["valid_until"].is_string());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn old_observations_stay_unclassified_across_upgrade_and_restore(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let original = f.context(&f.token).await;
    f.send(&original, "compliant").await;
    sqlx::query("ALTER TABLE oe_review_observations DROP COLUMN disposition")
        .execute(&pool)
        .await
        .unwrap();
    install(&pool).await.unwrap();
    let previous = f.context(&f.token).await;
    assert_eq!(previous["challenge"], original["challenge"]);
    expire_during_recording(&f, &previous, "noncompliant").await;
    let pending = f.envelope(&f.signal(&previous, "compliant"));
    // Apply the same epoch and reconciliation boundary as a restored archive.
    sqlx::query(
        "UPDATE oe_audit_retention SET review_required=true,revision=revision+1,
             stream_epoch=gen_random_uuid() WHERE singleton",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(f.deliver(pending.clone()).await, STALE);
    sqlx::query("UPDATE oe_audit_retention SET review_required=false WHERE singleton")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(f.deliver(pending).await, STALE);
    let restored = f.context(&f.token).await;
    assert_eq!(restored["on_hold"], false);
    assert!(restored["valid_until"].is_null());
    assert_ne!(restored["challenge"], previous["challenge"]);
    assert_eq!(f.inspect().await["items"][0]["can_release"], false);
    f.send(&restored, "compliant").await;
    assert_eq!(f.context(&f.token).await["on_hold"], true);
    assert_eq!(f.inspect().await["items"][0]["can_release"], true);
    install(&pool).await.unwrap();
    let observed: Vec<(String, Option<String>, bool)> = sqlx::query_as(
        "SELECT verdict,disposition,blocked FROM oe_review_observations ORDER BY revision",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        observed,
        [
            ("compliant".into(), None, false),
            ("noncompliant".into(), Some("containment_only".into()), true),
            ("compliant".into(), Some("accepted".into()), true)
        ]
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn invalid_time_at_arrival_does_not_replace_a_working_observation(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let initial = f.context(&f.token).await;
    let mut expired = f.signal(&initial, "noncompliant");
    expired["observed_at"] = json!(Utc::now() - Duration::seconds(40));
    expired["expires_at"] = json!(Utc::now() - Duration::seconds(20));
    assert_eq!(f.deliver(f.envelope(&expired)).await, STALE);
    f.send(&initial, "compliant").await;
    let before = f.context(&f.token).await;
    let mut future = f.signal(&initial, "quarantined");
    future["observed_at"] = json!(Utc::now() + Duration::minutes(1));
    assert_eq!(f.deliver(f.envelope(&future)).await, STALE);
    assert_eq!(f.context(&f.token).await, before);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM oe_review_observations")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}
