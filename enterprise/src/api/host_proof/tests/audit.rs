use super::*;

const OBSERVATIONS: &str = "oe_host_observations";
const AUDIT: &str = "oe_audit_evidence";

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_host_renewal_delayed_by_projection_records_only_the_withheld_outcome(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let _controller = f.controller().await;
    assert_eq!(f.publish(0, f.rules()).await, StatusCode::OK);
    let owner = f.store.authenticate(&f.token).await.unwrap().id();
    assert_eq!(
        f.send(&f.claim("compliant").await).await,
        StatusCode::NO_CONTENT
    );
    sqlx::query("UPDATE oe_host_sessions SET valid_until=clock_timestamp() WHERE host=$1")
        .bind(HOST)
        .execute(&pool)
        .await
        .unwrap();
    let before: i64 = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut late = f.claim("compliant").await;
    let deadline = Utc::now() + Duration::seconds(3);
    late["expires_at"] = json!(deadline);
    assert_eq!(
        blocked_until(&pool, AUDIT, deadline, f.send(&late)).await,
        STALE
    );
    assert!(f.wake(HOST).await.is_err());
    assert_eq!(f.send(&late).await, STALE);
    let fresh = f.claim("compliant").await;
    assert_eq!(f.send(&fresh).await, StatusCode::NO_CONTENT);
    assert_eq!(f.send(&fresh).await, STALE);
    f.wake(HOST).await.unwrap();
    let state: Vec<String> =
        sqlx::query_scalar("SELECT disposition FROM oe_host_observations ORDER BY revision")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(state, ["accepted", "containment_only", "accepted"]);
    let reporter = proof_audit::only_reporter(&pool).await;
    crate::delivery::tests::check_posture_receipts(
        &pool,
        before,
        &[
            (owner, None, "admin.workspace_hosts_inspected"),
            (reporter, None, "workspace_host.renewal_withheld"),
            (owner, None, "admin.workspace_hosts_inspected"),
            (reporter, None, "workspace_host.renewed_after_lapse"),
            (owner, None, "workspace.requested"),
        ],
        "workspace_host.renewal_withheld",
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn host_decisions_reach_both_receivers_without_the_report_or_case(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let _ctrl = f.controller().await;
    assert_eq!(f.publish(0, f.rules()).await, StatusCode::OK);
    let owner = f.store.authenticate(&f.token).await.unwrap().id();
    let independent = f.store.authenticate(&f.second).await.unwrap().id();
    let adverse = f.claim("noncompliant").await;
    let before: i64 = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(f.send(&adverse).await, StatusCode::NO_CONTENT);
    let mut fixed = adverse.clone();
    fixed["observed_at"] = json!(Utc::now());
    fixed["verdict"] = json!("compliant");
    assert_eq!(f.send(&fixed).await, StatusCode::NO_CONTENT);
    let evidence: Vec<(String, bool, String)> = sqlx::query_as(
        "SELECT verdict,held,disposition FROM oe_host_observations WHERE host=$1 ORDER BY revision",
    )
    .bind(HOST)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        evidence,
        [
            ("noncompliant".into(), true, "accepted".into()),
            ("compliant".into(), true, "accepted".into()),
        ]
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM history WHERE seq>$1")
            .bind(before)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    let held = f.list(&f.second).await;
    let revision = &held["hosts"][1]["revision"];
    assert_eq!(held["hosts"][1]["can_release"], true);
    assert_eq!(f.unlock(&f.token, revision).await, STALE);
    assert_eq!(f.unlock(&f.second, revision).await, StatusCode::NO_CONTENT);
    assert_eq!(f.unlock(&f.second, revision).await, STALE);
    let fresh = f.list(&f.second).await;
    assert_eq!(fresh["hosts"][1]["state"], "unknown");
    assert_ne!(fresh["hosts"][1]["controller_id"], fixed["controller_id"]);
    let local: Vec<Value> =
        sqlx::query_scalar("SELECT detail FROM history WHERE seq>$1 ORDER BY seq")
            .bind(before)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        local,
        [
            json!({"count":2}),
            json!({}),
            json!({"host":HOST,"revision":revision,"reference":"CASE-22"}),
            json!({}),
            json!({"count":2}),
        ]
    );
    crate::delivery::tests::check_host_receipts(
        &pool,
        before,
        &[
            (independent, "admin.workspace_hosts_inspected"),
            (owner, "workspace_host.release_denied"),
            (independent, "workspace_host.released"),
            (independent, "workspace_host.release_denied"),
            (independent, "admin.workspace_hosts_inspected"),
        ],
    )
    .await;
}

async fn blocked_until(
    pool: &PgPool,
    table: &str,
    deadline: DateTime<Utc>,
    request: impl Future<Output = StatusCode>,
) -> StatusCode {
    blocked_while(pool, table, request, async {
        sqlx::query(
            "SELECT pg_sleep(greatest(0,extract(epoch FROM $1::timestamptz-clock_timestamp())))",
        )
        .bind(deadline)
        .execute(pool)
        .await
        .unwrap();
    })
    .await
}

async fn blocked_while(
    pool: &PgPool,
    table: &str,
    request: impl Future<Output = StatusCode>,
    change: impl Future<Output = ()>,
) -> StatusCode {
    let mut gate = pool.begin().await.unwrap();
    let lock = match table {
        OBSERVATIONS => "LOCK TABLE oe_host_observations IN SHARE MODE",
        AUDIT => "LOCK TABLE oe_audit_evidence IN SHARE MODE",
        _ => unreachable!(),
    };
    sqlx::query(lock).execute(&mut *gate).await.unwrap();
    let (status, ()) = tokio::join!(request, async {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted AND relation=$1::text::regclass
                    AND database=(SELECT oid FROM pg_database WHERE datname=current_database()))",
            )
            .bind(table)
            .fetch_one(&mut *gate)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the handler must reach the blocked journal before the assertion");
        tokio::time::timeout(std::time::Duration::from_secs(10), change)
            .await
            .expect("the condition must change before unblocking the journal");
        gate.commit().await.unwrap();
    });
    status
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_controller_disconnect_while_recording_a_check_cannot_admit_the_replacement(
    pool: PgPool,
) {
    let f = Fixture::new(pool.clone()).await;
    let controller = f.controller().await;
    assert_eq!(f.publish(0, f.rules()).await, StatusCode::OK);
    let queued = f.claim("compliant").await;
    let status = blocked_while(&pool, OBSERVATIONS, f.send(&queued), async {
        drop(controller);
        while sqlx::query_scalar::<_,bool>(
            "SELECT oe_live_host(host,backend_pid,backend_since) FROM oe_host_sessions WHERE host=$1",
        )
        .bind(HOST)
        .fetch_one(&pool)
        .await
        .unwrap()
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }).await;
    assert_eq!(status, STALE);
    let stale: (String, bool) = sqlx::query_as(
        "SELECT disposition,valid_until>clock_timestamp() FROM oe_host_observations WHERE host=$1",
    )
    .bind(HOST)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stale, ("containment_only".into(), true));
    assert_eq!(f.list(&f.second).await["hosts"][1]["state"], "offline");
    let _replacement = f.controller().await;
    assert_eq!(f.send(&queued).await, STALE);
    assert!(f.wake(HOST).await.is_err());
    let fresh = f.claim("compliant").await;
    assert_ne!(fresh["controller_id"], queued["controller_id"]);
    assert_eq!(f.send(&fresh).await, StatusCode::NO_CONTENT);
    f.wake(HOST).await.unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_positive_expiring_during_journaling_cannot_reopen_the_previous_lease(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let mut ctrl = f.controller().await;
    assert_eq!(f.publish(0, f.rules()).await, StatusCode::OK);
    let good = f.claim("compliant").await;
    assert_eq!(f.send(&good).await, StatusCode::NO_CONTENT);
    let lease = f.wake(HOST).await.unwrap();
    let start = ctrl.next().await.unwrap().unwrap();
    ctrl.finish(&start, true).await.unwrap();
    let mut shorter = f.claim("compliant").await;
    let deadline = Utc::now() + Duration::seconds(3);
    shorter["expires_at"] = json!(deadline);
    assert!(lease.expires_at > deadline);
    assert_eq!(
        blocked_until(&pool, OBSERVATIONS, deadline, f.send(&shorter)).await,
        STALE
    );
    let dispositions: Vec<String> = sqlx::query_scalar(
        "SELECT disposition FROM oe_host_observations WHERE host=$1 ORDER BY revision",
    )
    .bind(HOST)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(dispositions, ["accepted", "containment_only"]);
    assert_eq!(f.list(&f.second).await["hosts"][1]["state"], "stale");
    assert!(f.wake(HOST).await.is_err());
    let stopped: (bool, String) = sqlx::query_as(
        "SELECT l.closed_at IS NOT NULL,w.state FROM workspace_leases l
          JOIN workspaces w ON w.seat_id=l.seat_id WHERE l.id=$1",
    )
    .bind(lease.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stopped, (true, "stopping".into()));
    let stop = ctrl.next().await.unwrap().unwrap();
    assert_eq!(stop.action, VmAction::Stop);
    assert!(stop.generation > start.generation);
    ctrl.finish(&stop, true).await.unwrap();
    assert_eq!(f.send(&shorter).await, STALE);
    assert_eq!(f.send(&good).await, STALE);
    assert_eq!(
        f.send(&f.claim("compliant").await).await,
        StatusCode::NO_CONTENT
    );
    assert_ne!(f.wake(HOST).await.unwrap().id, lease.id);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_expiring_drift_observation_imposes_a_hold_but_cannot_be_used_for_release(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let _ctrl = f.controller().await;
    assert_eq!(f.publish(0, f.rules()).await, StatusCode::OK);
    let mut drift = f.claim("compliant").await;
    drift["image_sha256"] = json!("c".repeat(64));
    let deadline = Utc::now() + Duration::seconds(3);
    drift["expires_at"] = json!(deadline);
    assert_eq!(
        blocked_until(&pool, OBSERVATIONS, deadline, f.send(&drift)).await,
        STALE
    );
    let recorded: (String, bool, String) =
        sqlx::query_as("SELECT verdict, held, disposition FROM oe_host_observations WHERE host=$1")
            .bind(HOST)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        recorded,
        ("quarantined".into(), true, "containment_only".into())
    );
    let held = f.list(&f.second).await;
    assert_eq!(held["hosts"][1]["state"], "held");
    assert_eq!(held["hosts"][1]["can_release"], false);
    assert_eq!(
        f.unlock(&f.second, &held["hosts"][1]["revision"]).await,
        STALE
    );
    // A short-lived remediation cannot lift that hold if it expires while recording the decision.
    let mut fixed = f.claim("compliant").await;
    let cutoff = Utc::now() + Duration::seconds(3);
    fixed["expires_at"] = json!(cutoff);
    assert_eq!(f.send(&fixed).await, StatusCode::NO_CONTENT);
    let ready = f.list(&f.second).await;
    assert_eq!(ready["hosts"][1]["can_release"], true);
    let rev = &ready["hosts"][1]["revision"];
    assert_eq!(
        blocked_until(&pool, AUDIT, cutoff, f.unlock(&f.second, rev)).await,
        STALE
    );
    let blocked = f.list(&f.second).await;
    assert_eq!(blocked["hosts"][1]["state"], "held");
    assert_eq!(&blocked["hosts"][1]["revision"], rev);
    assert_eq!(blocked["hosts"][1]["can_release"], false);
    assert_eq!(blocked["hosts"][1]["controller_id"], fixed["controller_id"]);
    assert!(f.wake(HOST).await.is_err());
    let actor = f.store.authenticate(&f.second).await.unwrap().id();
    let recorded: Vec<(Uuid,String,Value)> = sqlx::query_as(
        "SELECT h.actor_id,h.event,h.detail FROM history h
         JOIN oe_audit_evidence e USING(seq,event,actor_id)
         WHERE h.event IN ('workspace_host.released','workspace_host.release_denied') ORDER BY h.seq",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        recorded,
        vec![(actor, "workspace_host.release_denied".into(), json!({})); 2]
    );
    assert_eq!(
        f.send(&f.claim("compliant").await).await,
        StatusCode::NO_CONTENT
    );
    let new = f.list(&f.second).await;
    assert_eq!(
        f.unlock(&f.second, &new["hosts"][1]["revision"]).await,
        StatusCode::NO_CONTENT
    );
    assert!(f.wake(HOST).await.is_err());
    assert_eq!(
        f.send(&f.claim("compliant").await).await,
        StatusCode::NO_CONTENT
    );
    f.wake(HOST).await.unwrap();
}
