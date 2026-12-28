use super::*;
use crate::entitlement::tests::{claims, issue, signer};
use axum::{
    Router,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

mod tls;
pub(crate) use tls::{
    check_access_receipts, check_device_receipts, check_directory_receipts, check_host_receipts,
    check_posture_receipts, check_review_receipts,
};

pub(crate) fn test_key() -> Keyring {
    let key_file = std::env::temp_dir().join(format!("oe-audit-fixture-{}", Uuid::new_v4()));
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&key_file)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&key_file).unwrap();
    std::fs::remove_file(key_file).unwrap();
    key
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn hec_retries_an_unconfirmed_send_and_fences_late_results(pool: PgPool) {
    use tokio::sync::Notify;
    let store = openemployee_store::Store::from_pool(pool.clone())
        .await
        .unwrap();
    store.bootstrap("Example", "Operator").await.unwrap();
    let (signer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    licenses
        .import(&issue(&signer, &claims(org, Utc::now())))
        .await
        .unwrap();
    let delivery = Delivery::open(pool.clone(), licenses).await.unwrap();
    let key = test_key();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/hec", listener.local_addr().unwrap());
    let id = delivery
        .configure(&endpoint, Format::SplunkHec, 1, "fixture", &key)
        .await
        .unwrap();
    let received = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let requests = Arc::new(AtomicUsize::new(0));
    let receiver = Router::new().route(
        "/hec",
        post({
            let received = received.clone();
            let release = release.clone();
            let requests = requests.clone();
            move |headers: HeaderMap, axum::Json(body): axum::Json<serde_json::Value>| {
                let received = received.clone();
                let release = release.clone();
                let n = requests.fetch_add(1, Ordering::SeqCst);
                async move {
                    assert_eq!(headers["authorization"], "Splunk fixture");
                    assert_eq!(headers["idempotency-key"], format!("{id}:1"));
                    assert_eq!(body["event"]["event_id"], format!("{id}:1"));
                    assert!(body["event"]["record"].get("detail").is_none());
                    match n {
                        0 => {
                            received.notify_one();
                            release.notified().await;
                            r#"{"code":0}"#.to_owned()
                        }
                        1 => r#"{"code":7,"text":"private receiver error"}"#.to_owned(),
                        2 => "x".repeat(4097),
                        _ => r#"{"code":0,"text":"Success"}"#.to_owned(),
                    }
                }
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, receiver).await.unwrap() });
    let early = tokio::spawn({
        let delivery = delivery.clone();
        let key = key.clone();
        async move { delivery.step(id, &key).await.unwrap() }
    });
    tokio::time::timeout(Duration::from_secs(5), received.notified())
        .await
        .unwrap();
    assert!(delivery.rotate(id, 1, "too-soon", &key).await.is_err());
    assert!(!delivery.step(id, &key).await.unwrap());
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    let due = || {
        sqlx::query("UPDATE oe_audit_deliveries SET next_at=now() WHERE destination=$1")
            .bind(id)
            .execute(&pool)
    };
    sqlx::query("UPDATE oe_audit_destinations SET lease_until=now() WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        delivery.health(id).await.unwrap().last_result.as_deref(),
        Some("unconfirmed")
    );
    due().await.unwrap();
    assert!(!delivery.step(id, &key).await.unwrap());
    release.notify_one();
    assert!(!early.await.unwrap());
    let rejected = delivery.health(id).await.unwrap();
    assert_eq!(rejected.last_result.as_deref(), Some("rejected"));
    assert_eq!(rejected.delivered, 0);
    assert!(
        !serde_json::to_string(&rejected)
            .unwrap()
            .contains("private receiver error")
    );
    due().await.unwrap();
    assert!(!delivery.step(id, &key).await.unwrap());
    assert_eq!(
        delivery.health(id).await.unwrap().last_result.as_deref(),
        Some("invalid_receipt")
    );
    due().await.unwrap();
    assert!(delivery.step(id, &key).await.unwrap());
    let complete = delivery.health(id).await.unwrap();
    assert_eq!((complete.delivered, complete.backlog), (1, 0));
    assert_eq!(requests.load(Ordering::SeqCst), 4);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn retry_backfills_failed_event_with_same_key(pool: PgPool) {
    let store = openemployee_store::Store::from_pool(pool.clone())
        .await
        .unwrap();
    store
        .bootstrap("Audit Fixture", "Recovery admin")
        .await
        .unwrap();
    let (signer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let organization = licenses.status().await.unwrap().organization_id;
    let delivery = Delivery::open(pool.clone(), licenses.clone())
        .await
        .unwrap();
    let key = test_key();

    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/audit", l.local_addr().unwrap());
    let sent = Arc::new(AtomicUsize::new(0));
    let repeated = Arc::new(std::sync::Mutex::new(None::<String>));
    let app = Router::new().route(
        "/audit",
        post({
            let sent = sent.clone();
            move |headers: HeaderMap| {
                let sent = sent.clone();
                let repeated = repeated.clone();
                async move {
                    let id = headers["idempotency-key"].to_str().unwrap();
                    if sent.fetch_add(1, Ordering::SeqCst) == 0 {
                        assert_eq!(headers["authorization"], "Bearer local-fixture");
                        *repeated.lock().unwrap() = Some(id.to_owned());
                        (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "7200")])
                    } else {
                        assert_eq!(headers["authorization"], "Bearer renewed-fixture");
                        assert_eq!(repeated.lock().unwrap().as_deref(), Some(id));
                        (StatusCode::OK, [("retry-after", "0")])
                    }
                }
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    assert!(
        delivery
            .configure(&endpoint, Format::Https, 1, "local-fixture", &key)
            .await
            .is_err()
    );
    let now = Utc::now();
    let original = claims(organization, now);
    licenses.import(&issue(&signer, &original)).await.unwrap();
    let dest = delivery
        .configure(&endpoint, Format::Https, 1, "local-fixture", &key)
        .await
        .unwrap();
    assert!(!delivery.step(dest, &key).await.unwrap());
    let waiting = delivery.health(dest).await.unwrap();
    assert_eq!(waiting.delayed, 1);
    assert_eq!(waiting.first_pending, Some(1));
    assert_eq!(waiting.complete_through, None);
    assert_eq!(waiting.last_result.as_deref(), Some("throttled"));
    let delay = (waiting.next_retry_at.unwrap() - waiting.as_of).num_seconds();
    assert!((3570..=3600).contains(&delay));
    assert!(!delivery.step(dest, &key).await.unwrap());
    assert_eq!(waiting.credential_revision, 1);
    assert!(
        delivery
            .rotate(dest, 1, "wrong-ring", &test_key())
            .await
            .is_err()
    );
    assert_eq!(
        delivery
            .rotate(dest, 1, "renewed-fixture", &key)
            .await
            .unwrap(),
        2
    );
    assert!(delivery.rotate(dest, 1, "stale", &key).await.is_err());
    let rotated = delivery.health(dest).await.unwrap();
    assert_eq!(rotated.credential_revision, 2);
    assert!(rotated.rotated_at.is_some());
    assert_eq!(rotated.next_retry_at, waiting.next_retry_at);
    assert_eq!(rotated.backlog, waiting.backlog);
    sqlx::query("UPDATE oe_audit_deliveries SET next_at=clock_timestamp() WHERE destination=$1")
        .bind(dest)
        .execute(&pool)
        .await
        .unwrap();
    // Simulate passing the first term's end without relying on wall-clock sleeps.
    let mut ended = original.clone();
    ended.valid_until = now - chrono::Duration::minutes(1);
    sqlx::query("UPDATE oe_entitlements SET token=$1 WHERE license_id=$2")
        .bind(issue(&signer, &ended))
        .bind(original.license_id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(delivery.rotate(dest, 2, "expired", &key).await.is_err());
    assert!(delivery.step(dest, &key).await.is_err());
    assert_eq!(sent.load(Ordering::SeqCst), 1);
    assert_eq!(delivery.health(dest).await.unwrap().backlog, 1);
    let mut renewed = original.clone();
    renewed.revision += 1;
    renewed.valid_from = now - chrono::Duration::seconds(1);
    licenses.import(&issue(&signer, &renewed)).await.unwrap();
    assert!(delivery.step(dest, &key).await.unwrap());
    assert_eq!(delivery.health(dest).await.unwrap().delivered, 1);
    assert_eq!(sent.load(Ordering::SeqCst), 2);
    assert_eq!(delivery.health(dest).await.unwrap().backlog, 0);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn visibility_can_move_the_complete_prefix_back_without_losing_receipts(pool: PgPool) {
    let store = openemployee_store::Store::from_pool(pool.clone())
        .await
        .unwrap();
    let token = store.bootstrap("Delivery", "Operator").await.unwrap();
    let actor = store.authenticate(&token).await.unwrap().id();
    let (_, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let delivery = Delivery::open(pool.clone(), licenses).await.unwrap();
    let id = Uuid::new_v4();
    assert!(delivery.health(id).await.is_err());
    let insert = "INSERT INTO history(actor_id,event,detail)
                  VALUES($1,'fixture.event','{}') RETURNING seq";
    let first: i64 = sqlx::query_scalar(insert)
        .bind(actor)
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO oe_audit_destinations(id,endpoint,format,first_seq,secret)
                 VALUES($1,'https://example.invalid','https',$2,'')",
    )
    .bind(id)
    .bind(first)
    .execute(&pool)
    .await
    .unwrap();
    let mut rolled_back = pool.begin().await.unwrap();
    sqlx::query(insert)
        .bind(actor)
        .execute(&mut *rolled_back)
        .await
        .unwrap();
    rolled_back.rollback().await.unwrap();
    let mut late = pool.begin().await.unwrap();
    let pending: i64 = sqlx::query_scalar(insert)
        .bind(actor)
        .fetch_one(&mut *late)
        .await
        .unwrap();
    let last: i64 = sqlx::query_scalar(insert)
        .bind(actor)
        .fetch_one(&pool)
        .await
        .unwrap();
    let accept = "INSERT INTO oe_audit_deliveries(destination,seq,attempts,next_at,delivered_at)
                  VALUES($1,$2,1,now(),now())";
    for seq in [first, last] {
        sqlx::query(accept)
            .bind(id)
            .bind(seq)
            .execute(&pool)
            .await
            .unwrap();
    }
    let before = delivery.health(id).await.unwrap();
    assert_eq!(
        (before.complete_through, before.gaps, before.delivered),
        (Some(last), 0, 2)
    );
    late.commit().await.unwrap();
    let gap = delivery.health(id).await.unwrap();
    assert_eq!(
        (gap.complete_through, gap.cursor),
        (Some(first), Some(last))
    );
    assert_eq!(
        (gap.first_pending, gap.gaps, gap.backlog),
        (Some(pending), 1, 1)
    );
    assert!(gap.oldest_pending_at.is_some());
    sqlx::query(accept)
        .bind(id)
        .bind(pending)
        .execute(&pool)
        .await
        .unwrap();
    let after = delivery.health(id).await.unwrap();
    assert_eq!(
        (after.complete_through, after.gaps, after.backlog),
        (Some(last), 0, 0)
    );
    assert_eq!(after.delivered, 3);
    assert!(after.oldest_pending_at.is_none());
}
