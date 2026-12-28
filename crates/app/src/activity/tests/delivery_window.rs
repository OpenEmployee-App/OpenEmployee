use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn an_expired_settings_save_cannot_reenable_counts_after_a_replica_wait(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    store.require_activity_consent().await.unwrap();
    let token = store.bootstrap("Local only", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let id = store.claim_activity().await.unwrap().unwrap();
    let before = store.activity_settings(&admin).await.unwrap();
    let revision = before["revision"].as_i64().unwrap();
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM installation_activity FOR UPDATE")
        .execute(&mut *gate)
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET expires_at=clock_timestamp()+interval '2 seconds' WHERE principal_id=$1")
        .bind(admin.id()).execute(&pool).await.unwrap();
    let release = async {
        tokio::time::timeout(Duration::from_secs(8), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
                 AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *gate)
            .await
            .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        sqlx::query("SELECT pg_sleep_until(expires_at) FROM sessions WHERE principal_id=$1")
            .bind(admin.id())
            .execute(&mut *gate)
            .await
            .unwrap();
        gate.commit().await.unwrap();
    };
    let (saved, ()) = tokio::join!(
        store.change_activity_settings(&admin, preference(revision, true, true)),
        release
    );
    assert!(matches!(saved, Err(Error::Denied)));
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT revision=$1 AND NOT include_counts AND usage_since IS NULL AND report_id=$2
          AND attempts=1 AND NOT EXISTS(SELECT FROM history WHERE event='installation.activity_preferences')
         FROM installation_activity"
    ).bind(revision).bind(id).fetch_one(&pool).await.unwrap());
    installation_only(&store, id).await;
}

// Only this disposable database's reporting pool observes the test clock.
// Cross midnight without modifying host time, the real scheduler or production SQL.
async fn calendar(pool: &sqlx::PgPool) -> sqlx::PgPool {
    let original = Store::from_pool(pool.clone()).await.unwrap();
    let admin = original.bootstrap("Calendar", "Owner").await.unwrap();
    let admin = original.authenticate(&admin).await.unwrap();
    original
        .change_activity_settings(&admin, preference(1, true, true))
        .await
        .unwrap();
    sqlx::raw_sql(
        "CREATE SCHEMA reporting_fixture;
         CREATE TABLE reporting_fixture.clock (instant timestamptz NOT NULL);
         INSERT INTO reporting_fixture.clock VALUES ('2024-02-29 23:59:59.999999+00');
         CREATE FUNCTION reporting_fixture.statement_timestamp() RETURNS timestamptz
            LANGUAGE SQL STABLE AS 'SELECT instant FROM reporting_fixture.clock';
         CREATE FUNCTION reporting_fixture.clock_timestamp() RETURNS timestamptz
            LANGUAGE SQL VOLATILE AS 'SELECT instant FROM reporting_fixture.clock';
         UPDATE installation_activity SET usage_since='2024-02-29 00:00:00+00';
         INSERT INTO principals(id,name,kind) VALUES(gen_random_uuid(),'Paused worker','agent');
         INSERT INTO teams(id,label) VALUES(gen_random_uuid(),'Local');
         INSERT INTO role_versions(role,digest,pack) VALUES('local','r1','{}');
         INSERT INTO seats(id,team_id,principal_id,name,role,role_digest,mode,paused)
            SELECT gen_random_uuid(),t.id,p.id,p.name,'local','r1','supervised',true
            FROM teams t CROSS JOIN principals p WHERE p.kind='agent';
         INSERT INTO tasks(id,seat_id,requester_id,title,input,state,created_at)
            SELECT gen_random_uuid(),s.id,p.id,d.label,'{}','done',d.instant::timestamptz
            FROM seats s CROSS JOIN principals p CROSS JOIN (VALUES
            ('before','2024-02-28 23:59:59.999999+00'), ('start','2024-02-29 00:00:00+00'),
            ('end','2024-02-29 23:59:59.999999+00'), ('after','2024-03-01 00:00:00+00')
            ) AS d(label,instant) WHERE p.kind='admin';
         INSERT INTO history(actor_id,task_id,event,detail,at)
            SELECT requester_id,id,'task.outcome_verified','{}',created_at FROM tasks WHERE title<>'end';
         INSERT INTO history(actor_id,task_id,event,detail,at)
            SELECT requester_id,id,'task.outcome_verified','{}','2024-02-29 23:59:59.999999+00'
            FROM tasks WHERE title='start';",
    )
    .execute(pool).await.unwrap();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|c, _| {
            Box::pin(async move {
                sqlx::query("SET search_path=public, reporting_fixture, pg_catalog")
                    .execute(&mut *c)
                    .await?;
                sqlx::query("SET TIME ZONE 'Pacific/Honolulu'")
                    .execute(c)
                    .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn midnight_expires_a_claim_and_counts_only_the_completed_utc_day(pool: sqlx::PgPool) {
    let senders = calendar(&pool).await;
    let first = Store::from_pool(senders.clone()).await.unwrap();
    let peer = Store::from_pool(senders.clone()).await.unwrap();
    let prior = first.claim_activity().await.unwrap().unwrap();
    let report = first.activity_payload(prior).await.unwrap().unwrap();
    assert_eq!(report.day.to_string(), "2024-02-29");
    assert!(report.usage.is_none());
    sqlx::query("UPDATE reporting_fixture.clock SET instant='2024-03-01 00:00:00+00'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(first.activity_payload(prior).await.unwrap().is_none());
    let (a, b) = tokio::join!(first.claim_activity(), peer.claim_activity());
    let reservations: Vec<_> = [a.unwrap(), b.unwrap()].into_iter().flatten().collect();
    assert_eq!(reservations.len(), 1);
    let next = reservations[0];
    assert_ne!(prior, next);
    first.acknowledge_activity(prior).await.unwrap();
    let body = peer.activity_payload(next).await.unwrap().unwrap();
    assert_eq!(
        serde_json::to_value(body).unwrap(),
        json!({
            "version":1,"day":"2024-03-01","report_id":next,"humans":1,"agents":1,
            "usage":{"tasks_created":2,"tasks_completed":1}
        })
    );
    assert!(peer.claim_activity().await.unwrap().is_none());
    senders.close().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn daily_wire_across_midnight_restore_and_missed_days(pool: sqlx::PgPool) {
    let senders = calendar(&pool).await;
    let a = Store::from_pool(senders.clone()).await.unwrap();
    let b = Store::from_pool(senders.clone()).await.unwrap();
    let wire = Arc::new(Mutex::new(Vec::new()));
    let observed = wire.clone();
    let app = Router::new().route(
        "/v1/activity",
        post(move |body: axum::body::Bytes| {
            let wire = observed.clone();
            async move {
                let mut posts = wire.lock().unwrap();
                posts.push(body);
                // The first March submission reached intake but the response
                // was not a confirmation, so the sender must keep its retry.
                if posts.len() == 2 {
                    StatusCode::BAD_GATEWAY
                } else {
                    StatusCode::NO_CONTENT
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1/activity", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = client().build().unwrap();
    let poll = async |at: &str| {
        sqlx::query("UPDATE reporting_fixture.clock SET instant=$1::text::timestamptz")
            .bind(at)
            .execute(&pool)
            .await
            .unwrap();
        let (one, two) = tokio::join!(
            attempt(&a, &client, &endpoint),
            attempt(&b, &client, &endpoint)
        );
        one.unwrap();
        two.unwrap();
    };
    poll("2024-02-29 23:59:59.999999+00").await;
    poll("2024-03-01 00:00:00+00").await;
    openemployee_store::activity::reset_on_restore(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    poll("2024-03-01 00:14:59.999999+00").await;
    assert_eq!(wire.lock().unwrap().len(), 2);
    poll("2024-03-01 00:15:00+00").await;
    poll("2024-03-04 08:00:00+00").await;
    server.abort();
    senders.close().await;
    let wire = wire.lock().unwrap();
    assert_eq!(wire.len(), 4);
    let messages: Vec<Value> = wire
        .iter()
        .map(|raw| serde_json::from_slice(raw).unwrap())
        .collect();
    let ids: Vec<_> = messages
        .iter()
        .map(|body| Uuid::parse_str(body["report_id"].as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(ids[1], ids[2]);
    assert_ne!(ids[0], ids[1]);
    assert!(!ids[..3].contains(&ids[3]));
    assert_eq!(
        messages,
        [
            json!({"version":1,"day":"2024-02-29","report_id":ids[0],"humans":1,"agents":1}),
            json!({"version":1,"day":"2024-03-01","report_id":ids[1],"humans":1,"agents":1,"usage":{"tasks_created":2,"tasks_completed":1}}),
            json!({"version":1,"day":"2024-03-01","report_id":ids[1]}),
            json!({"version":1,"day":"2024-03-04","report_id":ids[3]}),
        ]
    );
    // Optional fixture handoff only; no Node or collector dependency in Core.
    if let Some(path) = std::env::var_os("OPENEMPLOYEE_TEST_ACTIVITY_WIRE") {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        for raw in wire.iter() {
            out.write_all(raw).unwrap();
            out.write_all(b"\n").unwrap();
        }
    }
}

// A report can reach the collector even when its acknowledgement never arrives.
// Recheck consent on retry, but retain the key of the already accepted report.
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn a_lost_response_and_a_concurrent_opt_out_share_one_daily_retry(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Local only", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let replica = Store::from_pool(pool.clone()).await.unwrap();
    let received = Arc::new(tokio::sync::Notify::new());
    let started = received.clone();
    let reports = Arc::new(Mutex::new(Vec::new()));
    let captured = reports.clone();
    let app = Router::new().route(
        "/check",
        post(move |Json(body): Json<Value>| {
            let captured = captured.clone();
            let started = started.clone();
            async move {
                let first = {
                    let mut traffic = captured.lock().unwrap();
                    traffic.push(body);
                    traffic.len() == 1
                };
                if first {
                    started.notify_one();
                    std::future::pending::<()>().await;
                }
                StatusCode::NO_CONTENT
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/check", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = client().build().unwrap();
    let withdraw = async {
        tokio::time::timeout(Duration::from_secs(15), received.notified())
            .await
            .unwrap();
        assert!(replica.claim_activity().await.unwrap().is_none());
        let view = replica
            .change_activity_settings(&admin, preference(1, false, false))
            .await
            .unwrap();
        assert_eq!(view["attempts"], 1);
        assert!(view["delivered_at"].is_null() && view["humans"].is_null());
    };
    let (lost, ()) = tokio::join!(attempt(&store, &client, &endpoint), withdraw);
    assert!(
        lost.unwrap_err()
            .downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_timeout)
    );
    assert_eq!(reports.lock().unwrap().len(), 1);

    sqlx::query("UPDATE installation_activity SET next_attempt_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        attempt(&store, &client, &endpoint),
        attempt(&replica, &client, &endpoint)
    );
    a.unwrap();
    b.unwrap();
    server.abort();
    let view = store.activity_settings(&admin).await.unwrap();
    assert!(view["delivered_at"].is_string() && view["next_attempt_at"].is_null());
    assert_eq!(view["attempts"], 2);
    let reports = reports.lock().unwrap();
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[0]["humans"], 1);
    assert_eq!(reports[0]["agents"], 0);
    assert!(reports[0].get("usage").is_none());
    assert_eq!(
        reports[1],
        json!({
            "version":1, "day":reports[0]["day"], "report_id":reports[0]["report_id"]
        })
    );
}
