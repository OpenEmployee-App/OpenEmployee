use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expired_term_fences_the_worker_and_renewal_needs_a_new_decision(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let actor = f.store.authenticate(&f.token).await.unwrap();
    let task = f.store.submit(&actor, f.seat, "Match invoice", json!({
        "resource":"demo/billing/term", "field":"status", "value":"matched", "expected_revision":0
    }), "term").await.unwrap().id;
    assert_eq!(
        f.store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task }
    );
    let pending = f.store.detail(&actor, task).await.unwrap().review.unwrap();
    let approve = || f.store.approve(&actor, pending.id, &pending.digest);

    let mut term = licenses.require().await.unwrap();
    term.revision += 1;
    term.valid_until = Utc::now() + Duration::seconds(6);
    licenses.import(&issue(&issuer, &term)).await.unwrap();
    let prior = f.context(&f.token).await;
    f.send(&prior, "compliant").await;
    approve().await.unwrap();
    let queued = f.envelope(&f.signal(&prior, "compliant"));
    let limit: DateTime<Utc> =
        sqlx::query_scalar("SELECT expires_at FROM approvals WHERE proposal_id=$1")
            .bind(pending.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        limit.timestamp_micros(),
        term.valid_until.timestamp_micros()
    );
    sqlx::query(
        "SELECT pg_sleep(greatest(0,extract(epoch FROM $1::timestamptz-clock_timestamp()))+0.01)",
    )
    .bind(term.valid_until)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        licenses.status().await.unwrap().state,
        crate::licenses::State::Expired
    );
    assert_eq!(
        f.deliver(queued.clone()).await,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        f.store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task }
    );
    assert!(approve().await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );

    term.revision += 1;
    term.valid_from = term.valid_until;
    term.valid_until += Duration::days(30);
    licenses.import(&issue(&issuer, &term)).await.unwrap();
    assert_eq!(f.deliver(queued).await, STALE);
    let renewed = f.context(&f.token).await;
    assert_ne!(renewed["challenge"], prior["challenge"]);
    assert!(renewed["valid_until"].is_null());
    assert!(approve().await.is_err());
    f.send(&renewed, "compliant").await;
    let still_waiting = f.store.detail(&actor, task).await.unwrap();
    assert_eq!(still_waiting.task.state, "waiting_approval");
    assert!(still_waiting.receipts.is_empty());
    assert_eq!(still_waiting.review.unwrap().digest, pending.digest);
    approve().await.unwrap();
    assert!(
        matches!(f.store.fixture_step().await.unwrap(), Step::Verified {task_id,..} if task_id == task)
    );
    assert_eq!(
        f.store.detail(&actor, task).await.unwrap().receipts.len(),
        1
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn pending_correction_caps_proof_before_its_scheduled_effective_time(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let previous = f.context(&f.token).await;
    let before_import = f.envelope(&f.signal(&previous, "compliant"));
    let mut correction = licenses.require().await.unwrap();
    correction.revision += 1;
    correction.valid_from = Utc::now() + Duration::seconds(8);
    licenses.import(&issue(&issuer, &correction)).await.unwrap();
    assert_eq!(f.deliver(before_import).await, STALE);
    let pending = f.context(&f.token).await;
    assert_ne!(pending["challenge"], previous["challenge"]);
    f.send(&pending, "compliant").await;
    let verified = f.context(&f.token).await;
    let until: DateTime<Utc> = serde_json::from_value(verified["valid_until"].clone()).unwrap();
    assert_eq!(
        until.timestamp_micros(),
        correction.valid_from.timestamp_micros()
    );
    let captured = f.signal(&pending, "compliant");
    let queued = f.envelope(&captured);
    let actor: Uuid = serde_json::from_value(pending["actor"].clone()).unwrap();
    // Hold the final journal insert across the change of signed revision.
    sqlx::raw_sql(
        "CREATE FUNCTION wait_for_revision() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
            PERFORM pg_sleep(greatest(0,extract(epoch FROM expires_at-clock_timestamp())) + 0.01)
              FROM oe_review_sessions WHERE device_id=NEW.device_id;
            RETURN NEW;
         END $$;
         CREATE TRIGGER hold_proof BEFORE INSERT ON oe_review_observations
         FOR EACH ROW EXECUTE FUNCTION wait_for_revision()",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(Utc::now() < correction.valid_from);
    assert_eq!(f.deliver(queued.clone()).await, STALE);
    sqlx::query("DROP TRIGGER hold_proof ON oe_review_observations")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM oe_review_observations")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        licenses.require().await.unwrap().revision,
        correction.revision
    );
    // The broker consults this function before the browser asks for a new reference.
    let valid: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT oe_review_evidence_until(principal_id,session_id,NULL)
            FROM oe_review_sessions WHERE principal_id=$1",
    )
    .bind(actor)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(valid.is_none());
    assert_eq!(f.deliver(queued.clone()).await, STALE);
    let active = f.context(&f.token).await;
    assert_ne!(active["challenge"], pending["challenge"]);
    assert!(active["valid_until"].is_null());
    assert_eq!(f.deliver(queued).await, STALE);
    let mut rebound = captured;
    rebound["challenge"] = active["challenge"].clone();
    assert_eq!(f.deliver(f.envelope(&rebound)).await, STALE);
    f.send(&active, "compliant").await;
    assert!(f.context(&f.token).await["valid_until"].is_string());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn restore_rejects_pending_success_before_and_after_reconciliation(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let hold = f.ready_hold().await;
    let original = f.context(&f.token).await;
    let captured = f.signal(&original, "compliant");
    let queued = f.envelope(&captured);
    sqlx::query(
        "UPDATE oe_audit_retention SET review_required=true,revision=revision+1,
             stream_epoch=gen_random_uuid() WHERE singleton",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(f.deliver(queued.clone()).await, STALE);
    sqlx::query("UPDATE oe_audit_retention SET review_required=false WHERE singleton")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(f.deliver(queued.clone()).await, STALE);
    let current = f.context(&f.token).await;
    assert_ne!(current["challenge"], original["challenge"]);
    assert!(current["valid_until"].is_null());
    assert_eq!(f.deliver(queued).await, STALE);
    // Even a signed reissuance referencing the new challenge must represent a new check.
    let mut rebound = captured;
    rebound["challenge"] = current["challenge"].clone();
    assert_eq!(f.deliver(f.envelope(&rebound)).await, STALE);
    assert_eq!(f.inspect().await["items"][0]["can_release"], false);
    f.send(&current, "compliant").await;
    let ready = f.inspect().await;
    assert_eq!(ready["items"][0]["revision"], hold.1 + 1);
    assert_eq!(ready["items"][0]["can_release"], true);
    f.attempt(&f.other, (hold.0, hold.1 + 1), StatusCode::NO_CONTENT)
        .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn upgrading_an_existing_device_requires_a_new_check_once(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let hold = f.ready_hold().await;
    let before = f.context(&f.token).await;
    let old = f.envelope(&f.signal(&before, "compliant"));
    sqlx::query("ALTER TABLE oe_review_devices DROP COLUMN positive_after")
        .execute(&pool)
        .await
        .unwrap();
    install(&pool).await.unwrap();
    assert_eq!(f.deliver(old).await, STALE);
    assert_eq!(f.inspect().await["items"][0]["can_release"], false);
    let updated = f.context(&f.token).await;
    assert_ne!(before["challenge"], updated["challenge"]);
    assert_eq!(updated["on_hold"], true);
    f.send(&updated, "compliant").await;
    install(&pool).await.unwrap();
    assert_eq!(f.context(&f.token).await["challenge"], updated["challenge"]);
    assert_eq!(f.inspect().await["items"][0]["can_release"], true);
    let current = (hold.0, hold.1 + 1);
    f.attempt(&f.token, current, STALE).await;
    f.attempt(&f.other, current, StatusCode::NO_CONTENT).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn release_rejects_delayed_success_even_for_an_unbound_sign_in(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let hold = f.ready_hold().await;
    let reviewer = f.context(&f.token).await;
    let unbound = f.context(&f.other).await;
    let delayed = f.envelope(&f.signal(&reviewer, "compliant"));
    let first_report = f.envelope(&f.signal(&unbound, "compliant"));
    f.attempt(&f.other, hold, StatusCode::NO_CONTENT).await;
    assert_eq!(f.deliver(delayed).await, STALE);
    assert_eq!(f.deliver(first_report).await, STALE);
    // An obsolete reference cannot report a new check, either.
    assert_eq!(
        f.deliver(f.envelope(&f.signal(&reviewer, "compliant")))
            .await,
        STALE
    );
    let fresh = f.context(&f.token).await;
    assert_ne!(fresh["challenge"], reviewer["challenge"]);
    assert!(fresh["valid_until"].is_null());
    assert!(f.context(&f.other).await["valid_until"].is_null());
    let snapshot: (i64, i64, i64) = sqlx::query_as(
        "SELECT revision, (SELECT count(*) FROM oe_review_observations WHERE device_id=d.id),
            (SELECT count(*) FROM oe_review_device_owners WHERE device_id=d.id)
         FROM oe_review_devices d WHERE id=$1 AND NOT blocked",
    )
    .bind(hold.0)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(snapshot, (hold.1 + 1, 3, 1));
    f.send(&fresh, "compliant").await;
    assert!(f.context(&f.token).await["valid_until"].is_string());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn release_does_not_suppress_a_late_device_wide_warning(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let hold = f.ready_hold().await;
    let reviewer = f.context(&f.token).await;
    let mut warning = f.signal(&reviewer, "quarantined");
    warning["challenge"] = Value::Null;
    warning["actor"] = Value::Null;
    let queued = f.envelope(&warning);
    f.attempt(&f.other, hold, StatusCode::NO_CONTENT).await;
    assert_eq!(f.deliver(queued.clone()).await, StatusCode::NO_CONTENT);
    assert_eq!(f.deliver(queued.clone()).await, STALE);
    let held = f.context(&f.token).await;
    assert_eq!(held["on_hold"], true);
    assert!(held["valid_until"].is_null());
    assert_eq!(f.inspect().await["items"][0]["can_release"], false);
    f.send(&held, "compliant").await;
    assert_eq!(f.deliver(queued).await, STALE);
    let remediated = f.inspect().await;
    assert_eq!(remediated["items"][0]["can_release"], true);
    f.attempt(&f.other, (hold.0, hold.1 + 3), StatusCode::NO_CONTENT)
        .await;
    let fresh = f.context(&f.token).await;
    assert_ne!(held["challenge"], fresh["challenge"]);
    assert_eq!(fresh["on_hold"], false);
    assert!(fresh["valid_until"].is_null());
    f.send(&fresh, "compliant").await;
    assert!(f.context(&f.token).await["valid_until"].is_string());
}
