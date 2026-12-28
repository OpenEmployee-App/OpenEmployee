use super::*;
use axum::routing::post;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn withheld_reports_trace_to_one_actor_without_sending_private_context(pool: PgPool) {
    let core = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = core.seed_fixture().await.unwrap();
    let admin = core.authenticate(&fixture.admin_token).await.unwrap();
    let member = core.add_employee(&admin, "PRIVATE employee").await.unwrap();
    let employee = core.employee_session(&admin, member.id).await.unwrap();
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    licenses
        .import(&issue(&issuer, &claims(org, Utc::now())))
        .await
        .unwrap();
    let sender = Delivery::open(pool.clone(), licenses.clone())
        .await
        .unwrap();
    install(&pool).await.unwrap();
    let site = Official { core, licenses };
    let key = crate::delivery::tests::test_key();

    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", tcp.local_addr().unwrap());
    let receiver = format!("{base}/PRIVATE-receiver");
    let received = Arc::new(Mutex::new(Vec::new()));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let app = routes(true)
        .route("/api/v1/enterprise/audit", get(crate::api::audit))
        .with_state(site.clone())
        .route(
            "/PRIVATE-receiver",
            post({
                let received = received.clone();
                let started = started.clone();
                let release = release.clone();
                move |headers: HeaderMap, Json(body): Json<Value>| {
                    let received = received.clone();
                    let started = started.clone();
                    let release = release.clone();
                    async move {
                        assert_eq!(headers["authorization"], "Bearer PRIVATE-fixture");
                        assert_eq!(headers["idempotency-key"], body["id"].as_str().unwrap());
                        assert!(!body.to_string().contains("PRIVATE"));
                        if body["event"]["type"] == "openemployee.supervision.v1" {
                            started.notify_one();
                            release.notified().await;
                        } else {
                            received.lock().unwrap().push(body);
                        }
                        StatusCode::NO_CONTENT
                    }
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let schedule = format!("{base}/api/v1/enterprise/supervision/reports/company");
    let audit = format!("{base}/api/v1/enterprise/audit");
    let first: i64 = sqlx::query_scalar("SELECT coalesce(max(seq),0)+1 FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    let destination = sender
        .configure(
            &receiver,
            crate::delivery::Format::Https,
            first,
            "PRIVATE-fixture",
            &key,
        )
        .await
        .unwrap();
    let write = |revision, enabled| {
        client.put(&schedule).bearer_auth(&fixture.admin_token)
        .json(&json!({"revision":revision,"enabled":enabled,"minute_utc":525,"destination":destination})).send()
    };
    let saved: Value = write(0, true)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(sample(&site).await.unwrap());
    // Advance the schedule once. One existing copy will be in flight and one unsent.
    sqlx::query("UPDATE oe_supervision_schedules SET next_report=now(),next_check=now()")
        .execute(&pool)
        .await
        .unwrap();
    assert!(sample(&site).await.unwrap());
    let copies: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM oe_supervision_reports ORDER BY seq")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(copies.len(), 2);
    let request = tokio::spawn({
        let key = key.clone();
        let sender = sender.clone();
        async move { sender.report_step(&key).await.unwrap() }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    // Sequence allocation survives rollback; neither journal nor projection should.
    let mut undo = pool.begin().await.unwrap();
    let hole: i64 = sqlx::query_scalar(
        "INSERT INTO history(actor_id,event) VALUES($1,'fixture.rolled_back') RETURNING seq",
    )
    .bind(admin.id())
    .fetch_one(&mut *undo)
    .await
    .unwrap();
    undo.rollback().await.unwrap();
    assert_eq!(write(1, false).await.unwrap().status(), StatusCode::OK);
    release.notify_one();
    assert!(!request.await.unwrap());
    assert_eq!(
        write(1, false).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert!(!sender.report_step(&key).await.unwrap());
    let state: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT state,last_result FROM oe_supervision_reports ORDER BY seq")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        state,
        vec![
            ("withheld".into(), Some("unconfirmed".into())),
            ("withheld".into(), None)
        ]
    );
    let results:Vec<(String,Value)>=sqlx::query_as(
        "SELECT event,detail FROM history WHERE actor_id=$1 AND event LIKE 'supervision.report_%' ORDER BY seq")
        .bind(admin.id()).fetch_all(&pool).await.unwrap();
    let detail = |index: usize| json!({"report":copies[index],"schedule":saved["id"],"revision":1});
    assert_eq!(
        results,
        vec![
            ("supervision.report_withheld_unconfirmed".into(), detail(0)),
            ("supervision.report_withheld".into(), detail(1))
        ]
    );
    // A later edit cannot rediscover a previously withheld report.
    assert_eq!(write(2, true).await.unwrap().status(), StatusCode::OK);
    assert!(sample(&site).await.unwrap());
    // An automated pause has no verified person to name as the editor.
    sqlx::query("UPDATE oe_supervision_schedules SET enabled=false,revision=revision+1")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        client
            .get(&audit)
            .bearer_auth(&employee)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let export = client
        .get(&audit)
        .bearer_auth(&fixture.admin_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(export.headers()[header::CACHE_CONTROL], "no-store");
    let page: Vec<Value> = export.json().await.unwrap();
    assert!(!json!(page).to_string().contains("PRIVATE"));
    type Evidence = (i64, String, Uuid, Uuid, Uuid, DateTime<Utc>, DateTime<Utc>);
    let journal: Vec<Evidence> = sqlx::query_as(
        "SELECT h.seq,h.event,h.actor_id,e.event_id,e.stream_epoch,h.at,e.recorded_at
        FROM history h JOIN oe_audit_evidence e ON e.seq=h.seq AND e.event=h.event
          AND e.actor_id=h.actor_id AND e.at=h.at AND e.task_id IS NULL AND e.class='company'
        WHERE h.seq>=$1 ORDER BY h.seq",
    )
    .bind(first)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        journal.iter().map(|r| r.1.as_str()).collect::<Vec<_>>(),
        [
            "supervision.schedule_changed",
            "supervision.report_withheld_unconfirmed",
            "supervision.report_withheld",
            "supervision.schedule_changed",
            "supervision.schedule_changed",
            "admin.audit_exported"
        ]
    );
    assert!(journal.iter().all(|r| r.0 != hole && r.2 == admin.id()));
    assert!(journal[0].0 < hole && journal[1].0 > hole);
    let projected = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM history WHERE seq>=$1")
        .bind(first)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(projected, journal.len() as i64);
    for _ in &journal {
        assert!(sender.step(destination, &key).await.unwrap());
    }
    assert!(!sender.step(destination, &key).await.unwrap());
    let health = serde_json::to_value(sender.health(destination).await.unwrap()).unwrap();
    assert_eq!(health["gaps"], 0);
    assert_eq!(health["complete_through"], journal.last().unwrap().0);
    assert_eq!(health["backlog"], 0);
    let delivered = received.lock().unwrap();
    assert_eq!(delivered.len(), journal.len());
    for (i, (seq, event, actor, event_id, epoch, at, recorded)) in journal.iter().enumerate() {
        let mut record = json!({"seq":seq,"event":event,"event_id":event_id,"stream_epoch":epoch,
            "actor_id":actor,"task_id":null,"at":at});
        assert_eq!(
            delivered[i],
            json!({"id":format!("{destination}:{seq}"),"event":record})
        );
        // Reading the export journals its own inspection after the page was assembled.
        if i + 1 < journal.len() {
            record["class"] = json!("company");
            record["recorded_at"] = json!(recorded);
            assert_eq!(page[journal.len() - 2 - i], record);
        }
    }
    server.abort();
}
