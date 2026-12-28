//! From a real rollout refusal to two independent loopback TLS receivers.
use super::*;
use serde_json::Value;

#[derive(Debug)]
struct Refusal {
    seq: i64,
    event_id: Uuid,
    epoch: Uuid,
    record: Value,
}

async fn refusals(pool: &PgPool) -> (Licenses, [Refusal; 2]) {
    let core = openemployee_store::Store::from_pool(pool.clone())
        .await
        .unwrap();
    let fixture = core.seed_fixture().await.unwrap();
    let admin = core.authenticate(&fixture.admin_token).await.unwrap();
    let seat = core.directory(&admin).await.unwrap().remove(0);
    let mut role = core
        .export_role(&admin, &seat.role, &seat.role_digest)
        .await
        .unwrap();
    role.mission.push_str(" Verify PRIVATE release conditions.");
    let digest = core.publish_role(&admin, role).await.unwrap();
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    licenses
        .import(&issue(&issuer, &claims(org, Utc::now())))
        .await
        .unwrap();
    Delivery::install(pool).await.unwrap();
    let router = crate::rollouts::mount(core, licenses.clone())
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/v1/enterprise/rollouts",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let plan = json!({
        "minutes": 10,
        "changes": [{
            "seat": seat.id,
            "expected_digest": seat.role_digest,
            "digest": digest,
        }],
    });
    let mut ids = Vec::new();
    for _ in 0..2 {
        let body: Value = client
            .post(&base)
            .bearer_auth(&fixture.admin_token)
            .json(&plan)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let id: Uuid = serde_json::from_value(body["signoff"]["id"].clone()).unwrap();
        sqlx::query(
            "UPDATE oe_role_release_grants SET withdrawn_at=clock_timestamp() WHERE rollout_id=$1",
        )
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
        ids.push(id);
    }
    for (n, id) in ids.into_iter().enumerate() {
        if n == 1 {
            // Exercise both delivery-key formats, without claiming a full restore.
            sqlx::query("UPDATE oe_audit_retention SET stream_epoch=gen_random_uuid()")
                .execute(pool)
                .await
                .unwrap();
        }
        for _ in 0..2 {
            let response = client
                .post(format!("{base}/{id}/apply"))
                .bearer_auth(&fixture.admin_token)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::CONFLICT);
            assert!(response.bytes().await.unwrap().is_empty());
        }
    }
    server.abort();

    let rows: Vec<(i64, Uuid, Uuid, DateTime<Utc>)> = sqlx::query_as(
        "SELECT h.seq,e.event_id,e.stream_epoch,h.at
        FROM history h JOIN oe_audit_evidence e USING(seq,actor_id,event,at)
        WHERE h.event='release.apply_denied' AND h.actor_id=$1 AND h.task_id IS NULL
            AND h.detail='{}' AND e.class='company' ORDER BY h.seq",
    )
    .bind(admin.id())
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    let events = rows
        .into_iter()
        .map(|(seq, event_id, epoch, at)| Refusal {
            seq,
            event_id,
            epoch,
            record: json!({
                "seq": seq, "event_id": event_id, "stream_epoch": epoch,
                "actor_id": admin.id(), "task_id": null, "event": "release.apply_denied", "at": at,
            }),
        })
        .collect::<Vec<_>>();
    assert_ne!(events[0].epoch, events[1].epoch);
    assert_ne!(events[0].event_id, events[1].event_id);
    (licenses, events.try_into().unwrap())
}

#[derive(Clone, Copy, PartialEq)]
enum Reply {
    Reject,
    Ok,
    Truncate,
    Interrupt,
}

async fn deliver(pool: &PgPool, licenses: &Licenses, events: &[Refusal; 2], format: Format) {
    let [early, late] = events;
    let (mut listener, ca) = Receiver::bind().await;
    let (path, auth) = match format {
        Format::Https => ("/audit", "Bearer lab-secret"),
        Format::SplunkHec => ("/services/collector/event", "Splunk lab-secret"),
    };
    let url = format!("https://{}{path}", listener.local_addr().unwrap());
    let key = test_key();
    let mut delivery = restart(pool, licenses, &ca).await;
    let destination = delivery
        .configure(&url, format, early.seq, "lab-secret", &key)
        .await
        .unwrap();
    let original_key = format!("{destination}:{}", early.seq);
    let later_key = format!("{destination}:{}:{}", late.epoch, late.seq);
    let mut accepted = std::collections::BTreeMap::new();
    let mut first_payload = None;
    for (event, reply) in [
        (early, Reply::Reject),
        (late, Reply::Ok),
        (early, Reply::Truncate),
        (early, Reply::Interrupt),
        (early, Reply::Ok),
    ] {
        let sender = tokio::spawn({
            let key = key.clone();
            let service = delivery.clone();
            async move { service.step(destination, &key).await.unwrap() }
        });
        let packet = tokio::time::timeout(
            Duration::from_secs(10),
            Attempt::receive(&mut listener, path, auth),
        )
        .await
        .expect("the authorized event was not sent");
        let expected = if event.seq == early.seq {
            &original_key
        } else {
            &later_key
        };
        assert_eq!(&packet.key, expected);
        let body: Value = serde_json::from_slice(&packet.payload).unwrap();
        let event_time: DateTime<Utc> = serde_json::from_value(event.record["at"].clone()).unwrap();
        let envelope = match format {
            Format::Https => json!({"id":expected,"event":event.record}),
            Format::SplunkHec => json!({"event":{"event_id":expected,"record":event.record},
                "source":"openemployee","sourcetype":"openemployee:audit","time":event_time.timestamp()}),
        };
        assert_eq!(body, envelope);
        if event.seq == early.seq {
            assert_eq!(
                first_payload.get_or_insert_with(|| packet.payload.clone()),
                &packet.payload
            );
        }
        if reply != Reply::Reject {
            let prior = accepted.insert(packet.key.clone(), packet.payload.clone());
            assert_eq!(
                prior.is_some(),
                event.seq == early.seq && reply != Reply::Truncate
            );
        }

        if reply == Reply::Interrupt {
            // Receiver has the event; the sender exits before it can read a response.
            sender.abort();
            assert!(sender.await.unwrap_err().is_cancelled());
            drop(packet);
        } else {
            match (format, reply) {
                (_, Reply::Truncate) => packet.respond("200 OK", r#"{"code":0}"#, true).await,
                (Format::Https, Reply::Reject) => {
                    packet
                        .respond("503 Service Unavailable", "PRIVATE", false)
                        .await
                }
                (Format::SplunkHec, Reply::Reject) => {
                    packet
                        .respond("200 OK", r#"{"code":7,"text":"PRIVATE"}"#, false)
                        .await
                }
                (Format::Https, Reply::Ok) => packet.respond("200 OK", "accepted", false).await,
                (Format::SplunkHec, Reply::Ok) => {
                    packet.respond("200 OK", r#"{"code":0}"#, false).await
                }
                (_, Reply::Interrupt) => unreachable!(),
            }
            assert_eq!(
                sender.await.unwrap(),
                reply == Reply::Ok,
                "unexpected receipt for {}",
                format.name()
            );
        }
        let health = delivery.health(destination).await.unwrap();
        assert!(!serde_json::to_string(&health).unwrap().contains("PRIVATE"));
        if reply == Reply::Reject {
            assert_eq!(
                health.last_result.as_deref(),
                Some(match format {
                    Format::Https => "unavailable",
                    Format::SplunkHec => "rejected",
                })
            );
            assert_eq!(
                (
                    health.cursor,
                    health.delivered,
                    health.backlog,
                    health.delayed
                ),
                (None, 0, 2, 1)
            );
            continue;
        }
        if reply == Reply::Ok && event.seq == early.seq {
            break;
        }
        if reply == Reply::Truncate {
            assert_eq!(health.last_result.as_deref(), Some("unconfirmed"));
        }
        drop(delivery);
        delivery = restart(pool, licenses, &ca).await;
        let health = delivery.health(destination).await.unwrap();
        assert_eq!(
            (health.cursor, health.complete_through, health.first_pending),
            (Some(late.seq), None, Some(early.seq))
        );
        assert_eq!((health.delivered, health.gaps, health.backlog), (1, 1, 1));
        assert!(!delivery.step(destination, &key).await.unwrap());

        // Move only the fixture clocks. A replacement process must respect
        // both the interrupted sender's lease and the scheduled retry.
        sqlx::query(
            "UPDATE oe_audit_deliveries SET next_at=clock_timestamp()
             WHERE destination=$1 AND seq=$2 AND delivered_at IS NULL",
        )
        .bind(destination)
        .bind(early.seq)
        .execute(pool)
        .await
        .unwrap();
        if reply == Reply::Interrupt {
            assert_eq!(health.last_result.as_deref(), Some("sending"));
            assert!(!delivery.step(destination, &key).await.unwrap());
            sqlx::query(
                "UPDATE oe_audit_destinations SET lease_until=clock_timestamp() WHERE id=$1",
            )
            .bind(destination)
            .execute(pool)
            .await
            .unwrap();
            assert_eq!(
                delivery
                    .health(destination)
                    .await
                    .unwrap()
                    .last_result
                    .as_deref(),
                Some("unconfirmed")
            );
        }
    }
    assert_eq!(accepted.len(), 2);
    drop(delivery);
    let recovered = restart(pool, licenses, &ca).await;
    assert!(!recovered.step(destination, &key).await.unwrap());
    let done = recovered.health(destination).await.unwrap();
    assert_eq!(
        (done.cursor, done.complete_through),
        (Some(late.seq), Some(late.seq))
    );
    assert_eq!(
        (done.delivered, done.backlog, done.delayed, done.gaps),
        (2, 0, 0, 0)
    );
    let receipts: Vec<(i64, i32, bool)> = sqlx::query_as(
        "SELECT seq,attempts,delivered_at IS NOT NULL
        FROM oe_audit_deliveries WHERE destination=$1 ORDER BY seq",
    )
    .bind(destination)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(receipts, vec![(early.seq, 4, true), (late.seq, 1, true)]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn rollout_refusals_recover_original_keys_after_interrupted_receipts(pool: PgPool) {
    let (licenses, events) = refusals(&pool).await;
    for format in [Format::SplunkHec, Format::Https] {
        deliver(&pool, &licenses, &events, format).await;
    }
}
