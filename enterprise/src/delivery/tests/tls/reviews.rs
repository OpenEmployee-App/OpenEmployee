//! Follow the real review journal into both receiver formats and the receipt ledger.
use super::*;
use serde_json::Value;

#[derive(FromRow)]
struct Review {
    seq: i64,
    event_id: Uuid,
    stream_epoch: Uuid,
    actor_id: Uuid,
    task_id: Option<Uuid>,
    event: String,
    at: DateTime<Utc>,
}

impl Review {
    fn envelope(&self, format: Format, key: &str) -> Value {
        let record = json!({
            "seq":self.seq, "event_id":self.event_id, "stream_epoch":self.stream_epoch,
            "actor_id":self.actor_id, "task_id":self.task_id, "event":self.event, "at":self.at
        });
        match format {
            Format::Https => json!({"id":key, "event":record}),
            Format::SplunkHec => json!({"source":"openemployee","sourcetype":"openemployee:audit",
                "time":self.at.timestamp(), "event":{"event_id":key,"record":record}}),
        }
    }
}

pub(crate) async fn check_review_receipts(
    pool: &PgPool,
    before: i64,
    expected: &[(Uuid, Uuid, &str)],
) {
    // Audit evidence has its own UUID, but must describe the same work as
    // the original, actor-attributed history. Case and revision references
    // are local only, never part of either outbound envelope.
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM history WHERE seq>$1")
        .bind(before)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(count as usize, expected.len());
    let rows: Vec<Review> = sqlx::query_as(
        "SELECT h.seq,e.event_id,e.stream_epoch,h.actor_id,h.task_id,h.event,h.at
         FROM history h JOIN oe_audit_evidence e USING(seq,actor_id,event,at)
         JOIN oe_content_cases c ON c.stream_epoch=e.stream_epoch
            AND CASE WHEN h.event='quarantine.mask_withdrawn' THEN h.detail->>'case'=c.id::text
                     ELSE c.task_id=h.task_id END
         WHERE h.seq>$1 AND h.task_id IS NOT DISTINCT FROM e.task_id
           AND e.class=CASE WHEN h.event='quarantine.mask_withdrawn' THEN 'company' ELSE 'work' END
           AND e.retired_at IS NULL AND h.detail =
             CASE WHEN h.event='task.revised' THEN jsonb_build_object('previous_revision',c.task_revision)
             ELSE jsonb_build_object('case',c.id,'task_revision',c.task_revision,
                 'policy_revision',c.policy_revision,'rules_revision',c.rules_revision) END
         ORDER BY h.seq"
    ).bind(before).fetch_all(pool).await.unwrap();
    assert_eq!(rows.len(), expected.len());
    for (row, item) in rows.iter().zip(expected) {
        assert_eq!(
            (row.task_id, row.actor_id, row.event.as_str()),
            (
                (item.2 != "quarantine.mask_withdrawn").then_some(item.0),
                item.1,
                item.2
            )
        );
    }
    verify_both(pool, &rows, "quarantine.mask_previewed").await;
}

pub(crate) async fn check_device_receipts(pool: &PgPool, before: i64, expected: &[(Uuid, &str)]) {
    check_receipts(pool, before, expected, "company", "posture.release_denied").await;
}

pub(crate) async fn check_host_receipts(pool: &PgPool, before: i64, expected: &[(Uuid, &str)]) {
    check_receipts(
        pool,
        before,
        expected,
        "company",
        "workspace_host.release_denied",
    )
    .await;
}

pub(crate) async fn check_directory_receipts(
    pool: &PgPool,
    before: i64,
    expected: &[(Uuid, &str)],
) {
    check_receipts(
        pool,
        before,
        expected,
        "identity",
        "scim.employee_version_rejected",
    )
    .await;
}

pub(crate) async fn check_access_receipts(
    pool: &PgPool,
    before: i64,
    expected: &[(Uuid, &str)],
    retry: &str,
) {
    check_receipts(pool, before, expected, "company", retry).await;
}

pub(crate) async fn check_posture_receipts(
    pool: &PgPool,
    before: i64,
    expected: &[(Uuid, Option<Uuid>, &str)],
    retry: &str,
) {
    // One interval can include work by the human, worker and reporting
    // service. The last never inherits a task or employee identity.
    let rows: Vec<Review> = sqlx::query_as(
        "SELECT h.seq,e.event_id,e.stream_epoch,h.actor_id,h.task_id,h.event,h.at
         FROM history h JOIN oe_audit_evidence e USING(seq,actor_id,event,at)
         WHERE h.seq>$1 AND h.task_id IS NOT DISTINCT FROM e.task_id AND e.retired_at IS NULL
           AND e.class=CASE WHEN h.task_id IS NULL THEN 'company' ELSE 'work' END
         ORDER BY h.seq",
    )
    .bind(before)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| (r.actor_id, r.task_id, r.event.as_str()))
            .collect::<Vec<_>>(),
        expected
    );
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM history WHERE seq>$1")
        .bind(before)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(total as usize, rows.len());
    verify_both(pool, &rows, retry).await;
}

async fn check_receipts(
    pool: &PgPool,
    before: i64,
    expected: &[(Uuid, &str)],
    class: &str,
    retry: &str,
) {
    let rows: Vec<Review> = sqlx::query_as(
        "SELECT h.seq,e.event_id,e.stream_epoch,h.actor_id,h.task_id,h.event,h.at
           FROM history h JOIN oe_audit_evidence e USING(seq,actor_id,event,at)
           WHERE h.seq>$1 AND h.task_id IS NULL AND e.task_id IS NULL
              AND e.class=$2 AND e.retired_at IS NULL ORDER BY h.seq",
    )
    .bind(before)
    .bind(class)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), expected.len());
    for (row, item) in rows.iter().zip(expected) {
        assert_eq!((row.actor_id, row.event.as_str()), *item);
    }
    verify_both(pool, &rows, retry).await;
}

async fn verify_both(pool: &PgPool, rows: &[Review], retry: &str) {
    let (_, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    for format in [Format::Https, Format::SplunkHec] {
        deliver(pool, &licenses, rows, format, retry).await;
    }
}

async fn deliver(pool: &PgPool, licenses: &Licenses, rows: &[Review], format: Format, retry: &str) {
    let initial: Uuid =
        sqlx::query_scalar("SELECT initial_epoch FROM oe_audit_retention WHERE singleton")
            .fetch_one(pool)
            .await
            .unwrap();
    let (mut receiver, ca) = Receiver::bind().await;
    let (path, auth) = match format {
        Format::Https => ("/audit", "Bearer fixture"),
        Format::SplunkHec => ("/services/collector/event", "Splunk fixture"),
    };
    let url = format!("https://{}{path}", receiver.local_addr().unwrap());
    let key = test_key();
    let mut delivery = restart(pool, licenses, &ca).await;
    let id = delivery
        .configure(&url, format, rows[0].seq, "fixture", &key)
        .await
        .unwrap();
    let retry_index = rows.iter().position(|r| r.event == retry).unwrap();
    let pending = rows[retry_index].seq;
    let mut order: Vec<_> = (0..rows.len()).collect();
    // A later success must not advance the contiguous prefix past a gap.
    order.insert(retry_index + 2, retry_index);
    let mut original = None;
    for index in order {
        let row = &rows[index];
        let reject = index == retry_index && original.is_none();
        let (sent, ()) = tokio::join!(delivery.step(id, &key), async {
            let packet = tokio::time::timeout(
                Duration::from_secs(10),
                Attempt::receive(&mut receiver, path, auth),
            )
            .await
            .expect("missing audit payload");
            let expected = if row.stream_epoch == initial {
                format!("{id}:{}", row.seq)
            } else {
                format!("{id}:{}:{}", row.stream_epoch, row.seq)
            };
            assert_eq!(packet.key, expected);
            assert_eq!(
                serde_json::from_slice::<Value>(&packet.payload).unwrap(),
                row.envelope(format, &expected)
            );
            if index == retry_index {
                assert_eq!(
                    original.get_or_insert_with(|| packet.payload.clone()),
                    &packet.payload
                );
            }
            match (format, reject) {
                (Format::Https, true) => {
                    packet
                        .respond("503 Service Unavailable", "PRIVATE", false)
                        .await
                }
                (Format::SplunkHec, true) => {
                    packet
                        .respond("200 OK", r#"{"code":7,"text":"PRIVATE"}"#, false)
                        .await
                }
                (Format::Https, false) => packet.respond("204 No Content", "", false).await,
                (Format::SplunkHec, false) => {
                    packet.respond("200 OK", r#"{"code":0}"#, false).await
                }
            }
        });
        assert_eq!(sent.unwrap(), !reject);
        if reject {
            let health = delivery.health(id).await.unwrap();
            assert_eq!(health.first_pending, Some(pending));
            assert_eq!(
                health.last_result.as_deref(),
                Some(match format {
                    Format::Https => "unavailable",
                    Format::SplunkHec => "rejected",
                })
            );
            assert!(!serde_json::to_string(&health).unwrap().contains("PRIVATE"));
            assert_eq!(health.delayed, 1);
            sqlx::query(
                "UPDATE oe_audit_deliveries SET next_at=clock_timestamp()+interval '1 hour'
                WHERE destination=$1 AND seq=$2 AND delivered_at IS NULL",
            )
            .bind(id)
            .bind(pending)
            .execute(pool)
            .await
            .unwrap();
            delivery = restart(pool, licenses, &ca).await;
        } else if index == retry_index + 1 {
            let health = delivery.health(id).await.unwrap();
            assert_eq!(
                (health.cursor, health.complete_through, health.gaps),
                (
                    Some(row.seq),
                    retry_index.checked_sub(1).map(|i| rows[i].seq),
                    1
                )
            );
            sqlx::query(
                "UPDATE oe_audit_deliveries SET next_at=clock_timestamp()
                WHERE destination=$1 AND seq=$2 AND delivered_at IS NULL",
            )
            .bind(id)
            .bind(pending)
            .execute(pool)
            .await
            .unwrap();
        }
    }
    assert!(!delivery.step(id, &key).await.unwrap());
    let done = delivery.health(id).await.unwrap();
    let end = Some(rows.last().unwrap().seq);
    assert_eq!((done.cursor, done.complete_through), (end, end));
    assert_eq!(
        (done.delivered, done.backlog, done.gaps),
        (rows.len() as i64, 0, 0)
    );
    let receipts: Vec<(i64, Uuid, Uuid, Option<Uuid>, i32)> = sqlx::query_as(
        "SELECT d.seq,e.event_id,e.actor_id,e.task_id,d.attempts
         FROM oe_audit_deliveries d JOIN oe_audit_evidence e USING(seq)
         WHERE d.destination=$1 AND d.delivered_at IS NOT NULL ORDER BY d.seq",
    )
    .bind(id)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(receipts.len(), rows.len());
    for (row, receipt) in rows.iter().zip(receipts) {
        assert_eq!(
            receipt,
            (
                row.seq,
                row.event_id,
                row.actor_id,
                row.task_id,
                if row.seq == pending { 2 } else { 1 }
            )
        );
    }
}
