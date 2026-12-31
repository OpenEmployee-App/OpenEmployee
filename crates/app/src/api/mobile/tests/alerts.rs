use super::*;
use openemployee_store::mobile::{ManagedAlertCheck, OperatorAlertTarget as Target};

const CHANNEL: &str = "apns_sandbox";

async fn read(phone: &Phone, principal_id: Uuid, task_id: Uuid) -> Target {
    let response = phone.ok(&json!({"action":"task","id":task_id})).await;
    let task = &response["task"];
    let review = &response["review"];
    assert_eq!(response["can_review"], true);
    Target {
        principal_id,
        device_id: Uuid::parse_str(&phone.code).unwrap(),
        channel: CHANNEL.into(),
        task_id,
        kind: decisions::Kind::Approve,
        revision: task["revision"].as_i64().unwrap(),
        requested_at: serde_json::from_value(task["updated_at"].clone()).unwrap(),
        proposal_id: serde_json::from_value(review["proposal_id"].clone()).unwrap(),
        digest: Some(review["digest"].as_str().unwrap().to_string()),
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn exact_alert_claim_matches_only_one_signed_device_and_pending_review(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let person = store.add_employee(&admin, "Duty reviewer").await.unwrap();
    store
        .add_membership(&admin, person.id, team, "reviewer")
        .await
        .unwrap();
    let reviewer = store
        .authenticate(&store.employee_session(&admin, person.id).await.unwrap())
        .await
        .unwrap();
    let mut ids = Vec::new();
    for label in ["earlier", "selected", "stale"] {
        let t=store.submit(&admin,seat,label,
            json!({"resource":format!("demo/billing/{label}"),"field":"status","value":"matched","expected_revision":0}),
            label).await.unwrap();
        assert_eq!(
            store.fixture_step().await.unwrap(),
            Step::AwaitingApproval { task_id: t.id }
        );
        ids.push(t.id);
    }
    let file = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut out = std::fs::OpenOptions::new()
        .mode(0o600)
        .write(true)
        .create_new(true)
        .open(&file)
        .unwrap();
    out.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Arc::new(Keyring::load(&file).unwrap());
    std::fs::remove_file(file).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = crate::api::router(
        store.clone(),
        Some(key.clone()),
        crate::artifacts::Artifacts(None),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let first = Phone::pair(&store, &admin, &base).await;
    let selected = Phone::pair(&store, &reviewer, &base).await;
    for (phone, marker) in [(&first, "a"), (&selected, "b")] {
        assert_eq!(
            phone
                .ok(&json!({"action":"push","channel":CHANNEL,"token":marker.repeat(64)}))
                .await,
            json!({"registered":true})
        );
    }
    let first_device = Uuid::parse_str(&first.code).unwrap();
    let pending = read(&selected, reviewer.id(), ids[0]).await;
    let target = read(&selected, reviewer.id(), ids[1]).await;
    let stale = read(&selected, reviewer.id(), ids[2]).await;
    let clocks = "SELECT id,alert_check_at FROM operator_devices ORDER BY id";
    let before: Vec<(Uuid, chrono::DateTime<Utc>)> =
        sqlx::query_as(clocks).fetch_all(&pool).await.unwrap();
    assert_eq!(before.len(), 2);
    // The proposal ID and digest still match, but the effect no longer does.
    sqlx::query("UPDATE proposals SET effect=jsonb_set(effect,'{arguments,value}',to_jsonb('different'::text)) WHERE task_id=$1")
        .bind(stale.task_id).execute(&pool).await.unwrap();
    for other in [
        Target {
            task_id: ids[0],
            ..target.clone()
        },
        Target {
            device_id: first_device,
            ..target.clone()
        },
        Target {
            principal_id: admin.id(),
            ..target.clone()
        },
        Target {
            revision: target.revision + 1,
            ..target.clone()
        },
        Target {
            requested_at: target.requested_at + chrono::Duration::microseconds(1),
            ..target.clone()
        },
        Target {
            channel: "apns".into(),
            ..target.clone()
        },
        Target {
            kind: decisions::Kind::Reconcile,
            ..target.clone()
        },
        Target {
            proposal_id: Some(Uuid::new_v4()),
            ..target.clone()
        },
        Target {
            digest: Some("0".repeat(64)),
            ..target.clone()
        },
        Target {
            proposal_id: None,
            digest: None,
            ..target.clone()
        },
        stale,
    ] {
        assert!(
            store
                .claim_operator_alert(&key, CHANNEL, None, &other)
                .await
                .unwrap()
                .is_none()
        );
    }
    sqlx::query("UPDATE memberships SET role='member' WHERE principal_id=$1")
        .bind(person.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        store
            .claim_operator_alert(&key, CHANNEL, None, &target)
            .await
            .unwrap()
            .is_none()
    );
    sqlx::query("UPDATE memberships SET role='reviewer' WHERE principal_id=$1")
        .bind(person.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(person.id)
        .execute(&pool)
        .await
        .unwrap();
    let denied: ManagedAlertCheck = |_, _| Box::pin(async { false });
    for guard in [None, Some(denied)] {
        assert!(
            store
                .claim_operator_alert(&key, CHANNEL, guard, &target)
                .await
                .unwrap()
                .is_none()
        );
    }
    // The identity check may yield after selecting the device. If its
    // registration disappears, even a successful license check cannot send.
    let unregister: ManagedAlertCheck = |store, device| {
        Box::pin(async move {
            sqlx::query(
                "UPDATE operator_devices SET push_token=NULL,push_channel=NULL WHERE id=$1",
            )
            .bind(device)
            .execute(store.postgres())
            .await
            .unwrap();
            true
        })
    };
    assert!(
        store
            .claim_operator_alert(&key, CHANNEL, Some(unregister), &target)
            .await
            .unwrap()
            .is_none()
    );
    let route_cleared: bool =
        sqlx::query_scalar("SELECT push_token IS NULL FROM operator_devices WHERE id=$1")
            .bind(target.device_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(route_cleared);
    selected
        .ok(&json!({"action":"push","channel":CHANNEL,"token":"b".repeat(64)}))
        .await;
    assert_eq!(
        before,
        sqlx::query_as::<_, (Uuid, chrono::DateTime<Utc>)>(clocks)
            .fetch_all(&pool)
            .await
            .unwrap()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM operator_alerts")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    let allow: ManagedAlertCheck = |_, _| Box::pin(async { true });
    let claim = || store.claim_operator_alert(&key, CHANNEL, Some(allow), &target);
    let (a, b) = tokio::join!(claim(), claim());
    let claimed = [a.unwrap(), b.unwrap()];
    assert_eq!(claimed.iter().flatten().count(), 1);
    let event = claimed.into_iter().flatten().next().unwrap();
    assert_eq!(event.task, ids[1]);
    assert!(event.token.as_str() == "b".repeat(64));
    // A lost provider response must not be replayed after the throttle passes.
    sqlx::query("UPDATE operator_devices SET alert_check_at=clock_timestamp() WHERE id=$1")
        .bind(target.device_id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(claim().await.unwrap().is_none());
    let recorded: (Uuid, Uuid, String) =
        sqlx::query_as("SELECT device_id,task_id,result FROM operator_alerts")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(recorded, (target.device_id, ids[1], "unconfirmed".into()));
    let queued = store
        .next_operator_alert(&key, CHANNEL, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(queued.task, ids[0]);
    assert!(queued.token.as_str() == "a".repeat(64));
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE principal_id=$1")
        .bind(person.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        store
            .claim_operator_alert(&key, CHANNEL, Some(allow), &pending)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        sqlx::query_scalar::<_, Uuid>("SELECT device_id FROM operator_alerts")
            .fetch_one(&pool)
            .await
            .unwrap(),
        first_device
    );

    // A verification event has no pending proposal. Its receipt still has
    // to be available when the operator claims it.
    let task = store
        .submit(&admin, seat, "Check the outcome", json!({}), "outcome")
        .await
        .unwrap();
    sqlx::query("UPDATE tasks SET state='waiting' WHERE id=$1")
        .bind(task.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(include_str!(
        "../../../../../store/src/tests/verified-report.sql"
    ))
    .bind(task.id)
    .bind("Local readback")
    .execute(&pool)
    .await
    .unwrap();
    let item = store
        .decisions(&admin, decisions::Query::default())
        .await
        .unwrap()
        .items
        .into_iter()
        .find(|item| item.task_id == task.id)
        .unwrap();
    assert_eq!(item.kind, decisions::Kind::Verify);
    let outcome = Target {
        principal_id: admin.id(),
        device_id: first_device,
        channel: CHANNEL.into(),
        task_id: item.task_id,
        kind: item.kind,
        revision: item.revision,
        requested_at: item.requested_at,
        proposal_id: None,
        digest: None,
    };
    sqlx::query("UPDATE operator_devices SET alert_check_at=clock_timestamp() WHERE id=$1")
        .bind(first_device)
        .execute(&pool)
        .await
        .unwrap();
    for verified in [false, true] {
        sqlx::query(
            "UPDATE receipts SET verified=$2 WHERE attempt_id IN
              (SELECT unnest(evidence) FROM task_outcomes WHERE task_id=$1)",
        )
        .bind(task.id)
        .bind(verified)
        .execute(&pool)
        .await
        .unwrap();
        let claim = store
            .claim_operator_alert(&key, CHANNEL, None, &outcome)
            .await
            .unwrap();
        assert_eq!(claim.map(|alert| alert.task), verified.then_some(task.id));
    }
    server.abort();
}
