use super::*;
use crate::{
    delivery::Delivery,
    entitlement::tests::{claims, issue, signer},
    licenses::Licenses,
};
use openemployee_store::Store;

mod audit;

#[test]
fn future_utc_boundary_skips_the_exact_current_occurrence() {
    let at: DateTime<Utc> = "2031-01-31T23:45:00Z".parse().unwrap();
    assert_eq!(next(at, 23 * 60 + 45, None), at + Duration::days(1));
    assert_eq!(next(at, 23 * 60 + 45, Some(5)), at + Duration::days(7));
    assert_eq!(next(at, 0, Some(6)), at + Duration::minutes(15));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn only_licensed_admins_schedule_aggregate_alerts_once_across_restarts(pool: PgPool) {
    let core = Store::from_pool(pool.clone()).await.unwrap();
    let f = core.seed_fixture().await.unwrap();
    let admin = core.authenticate(&f.admin_token).await.unwrap();
    let id = core.add_employee(&admin, "Requester").await.unwrap().id;
    let employee = core.employee_session(&admin, id).await.unwrap();
    let (signer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier.clone())
        .await
        .unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    let term = issue(&signer, &claims(org, Utc::now()));
    Delivery::install(&pool).await.unwrap();
    install(&pool).await.unwrap();
    let site = Official {
        core: core.clone(),
        licenses: licenses.clone(),
    };
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/v1/enterprise/supervision/reports",
        tcp.local_addr().unwrap()
    );
    let app = routes(false).with_state(site.clone());
    let server = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    let client = reqwest::Client::new();
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(f.seats[0])
        .fetch_one(&pool)
        .await
        .unwrap();
    let target = format!("{url}/{team}");
    let write =
        |token: &str, body: &Value| client.put(&target).bearer_auth(token).json(body).send();
    let fetch = |token: &str| client.get(&target).bearer_auth(token).send();
    let mut rule = json!({"revision":0,"enabled":true,"weekday":null,"minute_utc":780,"approvals":1,"overdue":1,"uncertain":1});
    assert_eq!(
        write(&f.admin_token, &rule).await.unwrap().status(),
        StatusCode::PAYMENT_REQUIRED
    );
    licenses.import(&term).await.unwrap();
    assert_eq!(
        fetch(&employee).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        write(&employee, &rule).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert!(
        write(&f.admin_token, &rule)
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert_eq!(
        write(&f.admin_token, &rule).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    for (n, seat) in [f.seats[0], f.seats[1], f.seats[1]].iter().enumerate() {
        let task = core
            .submit(
                &admin,
                *seat,
                "Private client",
                json!({"private":"Private evidence"}),
                &format!("case-{n}"),
            )
            .await
            .unwrap();
        core.create_commitment(
            &admin,
            task.id,
            "Private promise",
            Utc::now() + Duration::days(1),
        )
        .await
        .unwrap();
        sqlx::query("UPDATE tasks SET state='waiting_approval' WHERE id=$1")
            .bind(task.id)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE commitments SET due_at=now()-interval '1 day'")
        .execute(&pool)
        .await
        .unwrap();
    let (one, two) = tokio::join!(sample(&site), sample(&site));
    assert_ne!(one.unwrap(), two.unwrap());
    let observed = fetch(&f.admin_token).await.unwrap();
    assert_eq!(observed.headers()[header::CACHE_CONTROL], "no-store");
    let body: Value = observed.json().await.unwrap();
    assert_eq!(
        body["reports"][0]["counts"],
        json!({"overdue":1,"approvals":1,"uncertain":0})
    );
    assert_eq!(
        body["reports"][0]["raised"],
        json!(["overdue", "approvals"])
    );
    assert_eq!(body["reports"][0]["state"], "local");
    assert!(!body.to_string().contains("Private"));
    assert!(!body.to_string().contains(&f.seats[0].to_string()));
    // Skip an unchanged sample after reconstructing the component.
    install(&pool).await.unwrap();
    let replica = Official {
        core: core.clone(),
        licenses: Licenses::open(pool.clone(), verifier).await.unwrap(),
    };
    let due = || sqlx::query("UPDATE oe_supervision_schedules SET next_check=now()").execute(&pool);
    due().await.unwrap();
    assert!(sample(&replica).await.unwrap());
    let count = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM oe_supervision_reports").fetch_one(&pool)
    };
    assert_eq!(count().await.unwrap(), 1);
    sqlx::query("UPDATE tasks SET state='needs_reconciliation' WHERE seat_id=$1")
        .bind(f.seats[0])
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE oe_supervision_schedules SET next_report=now()-interval '3 days 30 minutes',next_check=now()")
        .execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM oe_entitlements")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        sample(&replica).await.unwrap_err(),
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        fetch(&f.admin_token).await.unwrap().status(),
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(count().await.unwrap(), 1);
    licenses.import(&term).await.unwrap();
    assert!(sample(&site).await.unwrap());
    assert_eq!(count().await.unwrap(), 2);
    let body: Value = fetch(&f.admin_token).await.unwrap().json().await.unwrap();
    let latest = &body["reports"][0];
    assert_eq!(latest["intervals"], 4);
    assert_eq!(latest["cleared"], json!(["approvals"]));
    assert_eq!(latest["raised"], json!(["uncertain"]));
    rule["enabled"] = json!(false);
    rule["revision"] = json!(1);
    assert!(
        write(&f.admin_token, &rule)
            .await
            .unwrap()
            .status()
            .is_success()
    );
    due().await.unwrap();
    assert!(!sample(&replica).await.unwrap());
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn external_opt_in_is_revocable_and_delivery_survives_endpoint_and_license_outages(
    pool: PgPool,
) {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::sync::Notify;
    let core = Store::from_pool(pool.clone()).await.unwrap();
    let f = core.seed_fixture().await.unwrap();
    let actor = core.authenticate(&f.admin_token).await.unwrap();
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let term = issue(
        &issuer,
        &claims(licenses.status().await.unwrap().organization_id, Utc::now()),
    );
    licenses.import(&term).await.unwrap();
    let delivery = Delivery::open(pool.clone(), licenses.clone())
        .await
        .unwrap();
    install(&pool).await.unwrap();
    let key = crate::delivery::tests::test_key();
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let receiver = delivery
        .configure(
            &format!("http://{}/report", tcp.local_addr().unwrap()),
            crate::delivery::Format::SplunkHec,
            1,
            "fixture-only",
            &key,
        )
        .await
        .unwrap();
    let site = Official {
        core,
        licenses: licenses.clone(),
    };
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(f.seats[1])
        .fetch_one(&pool)
        .await
        .unwrap();
    let schedule: Uuid = sqlx::query_scalar(
        "INSERT INTO oe_supervision_schedules
        (team_id,owner_id,enabled,revision,minute_utc,next_report,destination)
        VALUES($1,$2,true,1,200,now(),$3) RETURNING id",
    )
    .bind(team)
    .bind(actor.id())
    .bind(receiver)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(sample(&site).await.unwrap());
    let id: Uuid = sqlx::query_scalar("SELECT id FROM oe_supervision_reports")
        .fetch_one(&pool)
        .await
        .unwrap();
    let sent = Arc::new(AtomicUsize::new(0));
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let service = Router::new().route(
        "/report",
        axum::routing::post({
            let sent = sent.clone();
            let arrived = arrived.clone();
            let release = release.clone();
            move |headers: HeaderMap, Json(body): Json<Value>| {
                let n = sent.fetch_add(1, Ordering::SeqCst);
                let arrived = arrived.clone();
                let release = release.clone();
                async move {
                    assert_eq!(headers["authorization"], "Splunk fixture-only");
                    let signed = &body["event"];
                    assert_eq!(
                        headers["idempotency-key"],
                        signed["event_id"].as_str().unwrap()
                    );
                    if n < 2 {
                        assert_eq!(signed["event_id"], format!("supervision:{id}"));
                    }
                    let record = &signed["record"];
                    assert_eq!(record["team_id"], json!(team));
                    assert_eq!(
                        record["counts"],
                        json!({"overdue":0,"approvals":0,"uncertain":0})
                    );
                    assert_eq!(record.as_object().unwrap().len(), 8);
                    assert_eq!(body["sourcetype"], "openemployee:supervision");
                    if n == 0 {
                        return Json(json!({"code":7,"text":"private error"}));
                    }
                    if n == 2 {
                        arrived.notify_one();
                        release.notified().await;
                    }
                    Json(json!({"code":0}))
                }
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(tcp, service).await.unwrap() });
    assert!(!delivery.report_step(&key).await.unwrap());
    assert!(!delivery.report_step(&key).await.unwrap());
    assert_eq!(sent.load(Ordering::SeqCst), 1);
    sqlx::query("UPDATE oe_supervision_reports SET next_attempt=now()")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM oe_entitlements")
        .execute(&pool)
        .await
        .unwrap();
    assert!(delivery.report_step(&key).await.is_err());
    assert_eq!(sent.load(Ordering::SeqCst), 1);
    licenses.import(&term).await.unwrap();
    assert!(delivery.report_step(&key).await.unwrap());
    let success: bool = sqlx::query_scalar(
        "SELECT attempts=2 AND state='accepted' AND accepted_at IS NOT NULL
        AND NOT EXISTS(SELECT 1 FROM oe_audit_deliveries) FROM oe_supervision_reports",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(success);
    sqlx::query("UPDATE oe_supervision_schedules SET next_report=now(),next_check=now()")
        .execute(&pool)
        .await
        .unwrap();
    sample(&site).await.unwrap();
    let pending = tokio::spawn({
        let d = delivery.clone();
        let k = key.clone();
        async move { d.report_step(&k).await.unwrap() }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), arrived.notified())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE oe_supervision_schedules SET revision=revision+1,enabled=false WHERE id=$1",
    )
    .bind(schedule)
    .execute(&pool)
    .await
    .unwrap();
    release.notify_one();
    assert!(!pending.await.unwrap());
    assert!(!delivery.report_step(&key).await.unwrap());
    let state: bool = sqlx::query_scalar(
        "SELECT state='withheld' AND last_result='unconfirmed'
         AND accepted_at IS NULL FROM oe_supervision_reports ORDER BY seq DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(state);
    server.abort();
}
