use super::*;

const REJECTED: &str = "posture.release_denied";
const INSPECTED: &str = "admin.device_holds_inspected";
const ACCEPTED: &str = "posture.released";

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_device_renewal_cannot_choose_its_actor_or_outlive_a_delayed_projection(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let signed_in = f.context(&f.token).await;
    let other = f.context(&f.other).await;
    let admin = f.store.authenticate(&f.other).await.unwrap().id();
    f.send(&signed_in, "compliant").await;
    sqlx::query("UPDATE oe_review_devices SET expires_at=clock_timestamp()")
        .execute(&pool)
        .await
        .unwrap();
    let mut wrong = f.signal(&signed_in, "compliant");
    wrong["actor"] = other["actor"].clone();
    assert_eq!(f.deliver(f.envelope(&wrong)).await, STALE);
    let mut impersonation = f.signal(&signed_in, "compliant");
    impersonation["reporter_id"] = other["actor"].clone();
    assert_eq!(f.deliver(f.envelope(&impersonation)).await, INVALID);
    let mut invalid = f.envelope(&f.signal(&signed_in, "compliant"));
    invalid["signature"] = json!(B64.encode([0; 64]));
    assert_eq!(f.deliver(invalid).await, DENIED);
    assert!(f.context(&f.token).await["valid_until"].is_null());
    sqlx::query(
        "ALTER TABLE oe_audit_evidence ADD CONSTRAINT reject_renewal
       CHECK(event<>'posture.renewed_after_lapse') NOT VALID",
    )
    .execute(&pool)
    .await
    .unwrap();
    let blocked = f.envelope(&f.signal(&signed_in, "compliant"));
    assert_eq!(f.deliver(blocked).await, StatusCode::SERVICE_UNAVAILABLE);
    assert!(f.context(&f.token).await["valid_until"].is_null());
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS(SELECT FROM oe_posture_reporters)
          AND NOT EXISTS(SELECT FROM history WHERE event LIKE 'posture.renew%')
          AND (SELECT count(*) FROM oe_review_observations)=1"
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    sqlx::query("ALTER TABLE oe_audit_evidence DROP CONSTRAINT reject_renewal")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql(
        "CREATE FUNCTION delay_renewal() RETURNS trigger LANGUAGE plpgsql AS $$
        DECLARE cutoff timestamptz;
        BEGIN
           SELECT expires_at INTO STRICT cutoff FROM oe_review_devices;
           IF cutoff <= clock_timestamp() THEN RAISE EXCEPTION 'expired before projection'; END IF;
           PERFORM pg_sleep(extract(epoch FROM cutoff-clock_timestamp())+0.01);
           RETURN NEW;
        END $$;
        CREATE TRIGGER delay_renewal BEFORE INSERT ON oe_audit_evidence
           FOR EACH ROW WHEN (NEW.event='posture.renewed_after_lapse')
           EXECUTE FUNCTION delay_renewal()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let before: i64 = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(f.inspect().await["items"], json!([]));
    let mut short = f.signal(&signed_in, "compliant");
    short["expires_at"] = json!(Utc::now() + Duration::seconds(3));
    assert_eq!(f.deliver(f.envelope(&short)).await, STALE);
    sqlx::query("DROP TRIGGER delay_renewal ON oe_audit_evidence")
        .execute(&pool)
        .await
        .unwrap();
    assert!(f.context(&f.token).await["valid_until"].is_null());
    let fresh = f.envelope(&f.signal(&signed_in, "compliant"));
    assert_eq!(f.deliver(fresh.clone()).await, StatusCode::NO_CONTENT);
    assert_eq!(f.deliver(fresh).await, STALE);
    assert!(f.context(&f.token).await["valid_until"].is_string());
    f.send(&signed_in, "compliant").await;
    let reporter = proof_audit::only_reporter(&pool).await;
    assert_ne!(json!(reporter), signed_in["actor"]);
    assert_ne!(reporter, admin);
    crate::delivery::tests::check_posture_receipts(
        &pool,
        before,
        &[
            (admin, None, INSPECTED),
            (reporter, None, "posture.renewal_withheld"),
            (reporter, None, "posture.renewed_after_lapse"),
        ],
        "posture.renewal_withheld",
    )
    .await;
}

impl Fixture {
    pub(super) async fn ready_hold(&self) -> (Uuid, i64) {
        let context = self.context(&self.token).await;
        self.send(&context, "compliant").await;
        let mut adverse = self.signal(&context, "quarantined");
        adverse["actor"] = Value::Null;
        adverse["challenge"] = Value::Null;
        assert_eq!(
            self.deliver(self.envelope(&adverse)).await,
            StatusCode::NO_CONTENT
        );
        self.send(&context, "compliant").await;
        sqlx::query_as("SELECT id,revision FROM oe_review_devices WHERE blocked")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    pub(super) async fn inspect(&self) -> Value {
        self.client
            .get(format!("{}/posture/holds", self.base))
            .bearer_auth(&self.other)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    pub(super) async fn attempt(&self, who: &str, grant: (Uuid, i64), expected: StatusCode) {
        let reply = self
            .client
            .post(format!("{}/posture/holds/{}/release", self.base, grant.0))
            .bearer_auth(who)
            .json(&json!({"revision":grant.1,"reference":"PRIVATE-local-case"}))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), expected);
        assert!(reply.bytes().await.unwrap().is_empty());
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn device_release_events_reach_https_and_hec_without_provider_or_case_data(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let owner = f.store.authenticate(&f.token).await.unwrap().id();
    let admin = f.store.authenticate(&f.other).await.unwrap().id();
    let before: i64 = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    let hold = f.ready_hold().await;
    let observations: Vec<(String, bool)> = sqlx::query_as(
        "SELECT verdict,blocked FROM oe_review_observations WHERE device_id=$1 ORDER BY revision",
    )
    .bind(hold.0)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        observations,
        vec![
            ("compliant".into(), false),
            ("quarantined".into(), true),
            ("compliant".into(), true)
        ]
    );
    // A provider observation is not a review performed by the device owner.
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM history WHERE seq>$1")
            .bind(before)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    let list = f.inspect().await;
    assert_eq!(list["items"][0]["can_release"], true);
    f.attempt(&f.token, hold, STALE).await;
    f.attempt(&f.other, hold, StatusCode::NO_CONTENT).await;
    f.attempt(&f.other, hold, STALE).await;
    assert_eq!(f.inspect().await["items"], json!([]));
    let details: Vec<Value> =
        sqlx::query_scalar("SELECT detail FROM history WHERE seq>$1 ORDER BY seq")
            .bind(before)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        details,
        vec![
            json!({"count":1}),
            json!({}),
            json!({"device_id":hold.0,"reference":"PRIVATE-local-case","revision":hold.1}),
            json!({}),
            json!({"count":0})
        ]
    );
    crate::delivery::tests::check_device_receipts(
        &pool,
        before,
        &[
            (admin, INSPECTED),
            (owner, REJECTED),
            (admin, ACCEPTED),
            (admin, REJECTED),
            (admin, INSPECTED),
        ],
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn projection_failure_rolls_back_release_and_does_not_invent_a_denial(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let hold = f.ready_hold().await;
    sqlx::raw_sql(
        "CREATE FUNCTION reject_test_evidence() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'private fixture error'; END $$;
         CREATE TRIGGER reject_test_evidence BEFORE INSERT ON oe_audit_evidence
         FOR EACH ROW WHEN (NEW.event IN ('posture.released','posture.release_denied'))
         EXECUTE FUNCTION reject_test_evidence()",
    )
    .execute(&pool)
    .await
    .unwrap();
    for token in [&f.token, &f.other] {
        f.attempt(token, hold, StatusCode::SERVICE_UNAVAILABLE)
            .await;
    }
    assert_eq!(sqlx::query_scalar::<_,i64>(
        "SELECT count(*) FROM history WHERE event IN ('posture.release_denied','posture.released')")
        .fetch_one(&pool).await.unwrap(),0);
    let view = f.inspect().await;
    assert_eq!(view["items"][0]["revision"], hold.1);
    assert_eq!(view["items"][0]["can_release"], true);
    sqlx::query("DROP TRIGGER reject_test_evidence ON oe_audit_evidence")
        .execute(&pool)
        .await
        .unwrap();
    f.attempt(&f.other, hold, StatusCode::NO_CONTENT).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn signing_out_withdraws_the_remediation_used_for_an_independent_release(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let hold = f.ready_hold().await;
    assert_eq!(f.inspect().await["items"][0]["can_release"], true);
    let owner = f.store.authenticate(&f.token).await.unwrap();
    f.store.close_passkey_session(&owner).await.unwrap();
    let listed = f.inspect().await;
    f.attempt(&f.other, hold, STALE).await;
    assert_eq!(listed["items"][0]["can_release"], false);
    assert_eq!(f.inspect().await["items"][0]["revision"], hold.1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM history WHERE event='posture.released'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn the_remediation_login_must_outlast_the_release_decision(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let hold = f.ready_hold().await;
    sqlx::raw_sql(
        "CREATE FUNCTION wait_for_login_end() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             PERFORM pg_sleep(greatest(0,extract(epoch FROM s.expires_at-clock_timestamp()))+0.01)
               FROM sessions s JOIN oe_review_sessions b ON b.session_id=s.session_id;
             RETURN NEW;
         END $$;
         CREATE TRIGGER delay_release BEFORE INSERT ON oe_audit_evidence
         FOR EACH ROW WHEN (NEW.event='posture.released') EXECUTE FUNCTION wait_for_login_end()",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        sqlx::query(
            "UPDATE sessions s SET expires_at=clock_timestamp()+interval '3 seconds'
         FROM oe_review_sessions b WHERE s.session_id=b.session_id AND b.device_id=$1",
        )
        .bind(hold.0)
        .execute(&pool)
        .await
        .unwrap()
        .rows_affected(),
        1
    );
    assert_eq!(f.inspect().await["items"][0]["can_release"], true);
    f.attempt(&f.other, hold, STALE).await;
    assert_eq!(f.inspect().await["items"][0]["can_release"], false);
    let recorded: Vec<String> = sqlx::query_scalar(
        "SELECT h.event FROM history h JOIN oe_audit_evidence e USING(seq,event)
         WHERE h.event IN ('posture.released','posture.release_denied')",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(recorded, [REJECTED]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_proof_expiring_at_the_audit_projection_leaves_only_the_refusal(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let hold = f.ready_hold().await;
    let actor = f.store.authenticate(&f.other).await.unwrap().id();
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE oe_audit_evidence IN SHARE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE oe_review_sessions SET expires_at=clock_timestamp()+interval '3 seconds'
         WHERE device_id=$1",
    )
    .bind(hold.0)
    .execute(&pool)
    .await
    .unwrap();
    let ((), ()) = tokio::join!(f.attempt(&f.other, hold, STALE), async {
        tokio::time::timeout(std::time::Duration::from_secs(8),async {
            while !sqlx::query_scalar::<_,bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
                   AND relation='oe_audit_evidence'::regclass AND database=(SELECT oid FROM pg_database WHERE datname=current_database()))"
            ).fetch_one(&mut *gate).await.unwrap(){
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }).await.expect("the release must reach the held audit projection");
        sqlx::query(
            "SELECT pg_sleep(greatest(0,extract(epoch FROM expires_at-clock_timestamp())))
                 FROM oe_review_sessions WHERE device_id=$1",
        )
        .bind(hold.0)
        .execute(&mut *gate)
        .await
        .unwrap();
        gate.commit().await.unwrap();
    });
    let rows:Vec<(Uuid,String,Value)>=sqlx::query_as(
        "SELECT h.actor_id,h.event,h.detail FROM history h JOIN oe_audit_evidence e USING(seq,actor_id,event)
         WHERE h.event IN ('posture.released','posture.release_denied')"
    ).fetch_all(&pool).await.unwrap();
    assert_eq!(rows, [(actor, REJECTED.into(), json!({}))]);
    let saved = f.inspect().await;
    assert_eq!(saved["items"][0]["revision"], hold.1);
    assert_eq!(saved["items"][0]["can_release"], false);
    let context = f.context(&f.token).await;
    f.send(&context, "compliant").await;
    f.attempt(&f.other, hold, STALE).await;
    f.attempt(&f.other, (hold.0, hold.1 + 1), StatusCode::NO_CONTENT)
        .await;
    assert!(f.context(&f.token).await["valid_until"].is_null());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_restored_proof_must_match_the_active_license_and_revision(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let hold = f.ready_hold().await;
    let (license, revision): (Uuid, i64) = sqlx::query_as(
        "SELECT license_id,license_revision FROM oe_review_sessions WHERE device_id=$1",
    )
    .bind(hold.0)
    .fetch_one(&pool)
    .await
    .unwrap();
    for (id, rev) in [(Uuid::new_v4(), revision), (license, revision + 1)] {
        sqlx::query(
            "UPDATE oe_review_sessions SET license_id=$2,license_revision=$3 WHERE device_id=$1",
        )
        .bind(hold.0)
        .bind(id)
        .bind(rev)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(f.inspect().await["items"][0]["can_release"], false);
        f.attempt(&f.other, hold, STALE).await;
    }
    let refreshed = f.context(&f.token).await;
    assert!(refreshed["valid_until"].is_null());
    f.send(&refreshed, "compliant").await;
    let latest = f.inspect().await;
    assert_eq!(latest["items"][0]["can_release"], true);
    f.attempt(&f.other, (hold.0, hold.1 + 1), StatusCode::NO_CONTENT)
        .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn only_verified_admin_decisions_count_and_stale_epoch_cannot_be_released(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let hold = f.ready_hold().await;
    let person = f.store.authenticate(&f.token).await.unwrap();
    let employee = f.store.add_employee(&person, "Non-admin").await.unwrap().id;
    let token = f.store.employee_session(&person, employee).await.unwrap();
    f.attempt(&token, hold, StatusCode::FORBIDDEN).await;
    f.attempt("not-a-login", hold, StatusCode::UNAUTHORIZED)
        .await;
    let response = f
        .client
        .post(format!("{}/posture/holds/{}/release", f.base, hold.0))
        .bearer_auth(&f.other)
        .json(&json!({"revision":hold.1,"reference":"invalid reference"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), INVALID);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM history WHERE event=$1")
            .bind(REJECTED)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    let epoch: Uuid = sqlx::query_scalar(
        "UPDATE oe_audit_retention SET stream_epoch=gen_random_uuid(),
        review_required=true WHERE singleton RETURNING stream_epoch",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    f.attempt(&f.other, hold, STALE).await;
    sqlx::query("UPDATE oe_audit_retention SET review_required=false")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(f.inspect().await["items"][0]["can_release"], false);
    f.attempt(&f.other, hold, STALE).await;
    let admin = f.store.authenticate(&f.other).await.unwrap().id();
    let rows: Vec<(Uuid, Uuid, Value)> = sqlx::query_as(
        "SELECT e.actor_id,e.stream_epoch,h.detail FROM oe_audit_evidence e JOIN history h
         USING(seq,actor_id,event) WHERE e.event=$1 AND e.class='company'",
    )
    .bind(REJECTED)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows, [(admin, epoch, json!({})), (admin, epoch, json!({}))]);
    sqlx::query("DELETE FROM oe_entitlements")
        .execute(&pool)
        .await
        .unwrap();
    f.attempt(&f.other, hold, StatusCode::PAYMENT_REQUIRED)
        .await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM history WHERE event=$1")
            .bind(REJECTED)
            .fetch_one(&pool)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT revision FROM oe_review_devices WHERE id=$1 AND blocked"
        )
        .bind(hold.0)
        .fetch_one(&pool)
        .await
        .unwrap(),
        hold.1
    );
}
