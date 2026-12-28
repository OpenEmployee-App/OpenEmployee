use super::*;
use crate::{
    delivery::{Delivery, Format},
    entitlement::tests::{claims, issue, signer},
    licenses::Licenses,
};
use openemployee_store::Store;

mod denial;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn release_review_cannot_outlive_its_active_term(pool: sqlx::PgPool) {
    let core = Store::from_pool(pool.clone()).await.unwrap();
    let token = core.bootstrap("Firm", "Owner").await.unwrap();
    let owner = core.authenticate(&token).await.unwrap();
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    let mut term = claims(org, chrono::Utc::now());
    term.valid_until = chrono::Utc::now() + chrono::Duration::minutes(2);
    licenses.import(&issue(&issuer, &term)).await.unwrap();
    Delivery::install(&pool).await.unwrap();
    let site = Official {
        core,
        licenses: licenses.clone(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/v1/enterprise/audit/retention",
        listener.local_addr().unwrap()
    );
    let app = routes().with_state(site.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let change = |revision: i64, action: Value| {
        client
            .post(&url)
            .bearer_auth(&token)
            .json(&json!({"revision":revision,"change":action}))
            .send()
    };
    let seq:i64=sqlx::query_scalar("INSERT INTO history(actor_id,event,at) VALUES($1,'identity.review_target',now()-interval '40 days') RETURNING seq")
        .bind(owner.id()).fetch_one(&pool).await.unwrap();
    change(
        0,
        json!({"action":"policy","reference":"RET-1","identity_days":1}),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap();
    let held: Value = change(
        1,
        json!({"action":"hold","reference":"CASE-1","first_seq":seq,"last_seq":seq}),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    let hold = &held["result"]["hold"];
    let review = || async {
        let response: Value = change(2, json!({"action":"review","hold":hold}))
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        response["result"].clone()
    };
    let release = |ticket: &Value| {
        change(
            2,
            json!({"action":"release","hold":hold,"review":ticket["review"],"reference":"REL-1"}),
        )
    };
    let before = review().await;
    let until: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(before["expires_at"].clone()).unwrap();
    assert_eq!(
        until.timestamp_micros(),
        term.valid_until.timestamp_micros()
    );
    // Advance the isolated ledger to an expired signed test revision, then
    // renew it. Keep the original local administrator session alive.
    term.revision += 1;
    term.valid_until = chrono::Utc::now() - chrono::Duration::seconds(1);
    sqlx::query("INSERT INTO oe_entitlements(organization_id,license_id,revision,token) VALUES($1,$2,$3,$4)")
        .bind(org).bind(term.license_id).bind(i64::from(term.revision)).bind(issue(&issuer,&term))
        .execute(&pool).await.unwrap();
    assert_eq!(
        release(&before).await.unwrap().status(),
        StatusCode::PAYMENT_REQUIRED
    );
    sqlx::query("UPDATE oe_audit_retention SET next_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        sweep(&site).await.unwrap_err(),
        StatusCode::PAYMENT_REQUIRED
    );
    term.revision += 1;
    term.valid_until = chrono::Utc::now() + chrono::Duration::days(90);
    licenses.import(&issue(&issuer, &term)).await.unwrap();
    assert_eq!(
        release(&before).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(sweep(&site).await.unwrap(), 0);
    let upgrade = review().await;
    // Emulate an existing installation with an unbound review. An upgrade
    // invalidates only the old confirmation; another startup keeps new ones.
    sqlx::query(
        "ALTER TABLE oe_audit_release_reviews DROP COLUMN license_id, DROP COLUMN license_revision",
    )
    .execute(&pool)
    .await
    .unwrap();
    Delivery::install(&pool).await.unwrap();
    assert_eq!(
        release(&upgrade).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let current: i64 =
        sqlx::query_scalar("SELECT count(*) FROM oe_audit_protection WHERE seq=$1 AND held")
            .bind(seq)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(current, 1);
    let fresh = review().await;
    Delivery::install(&pool).await.unwrap();
    let mut changing = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:license',0))")
        .execute(&mut *changing)
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(3), release(&fresh))
            .await
            .unwrap()
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    changing.rollback().await.unwrap();
    term.revision += 1;
    term.valid_from = term.valid_until;
    term.valid_until += chrono::Duration::days(30);
    licenses.import(&issue(&issuer, &term)).await.unwrap();
    release(&fresh).await.unwrap().error_for_status().unwrap();
    sqlx::query("UPDATE oe_audit_retention SET next_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(sweep(&site).await.unwrap(), 1);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn hold_scope_review_expiry_restore_and_delivery_barriers(pool: sqlx::PgPool) {
    let core = Store::from_pool(pool.clone()).await.unwrap();
    let token = core.bootstrap("Firm", "Owner").await.unwrap();
    let owner = core.authenticate(&token).await.unwrap();
    let other = core.recovery_session(owner.id()).await.unwrap();
    let person = core.add_employee(&owner, "Colleague").await.unwrap();
    let employee = core.employee_session(&owner, person.id).await.unwrap();
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    let license = issue(&issuer, &claims(org, chrono::Utc::now()));
    let delivery = Delivery::open(pool.clone(), licenses.clone())
        .await
        .unwrap();
    let site = Official {
        core,
        licenses: licenses.clone(),
    };
    let app = routes()
        .route("/export", get(super::super::audit))
        .with_state(site.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let endpoint = format!("{origin}/api/v1/enterprise/audit/retention");
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    let get = |who: &str| client.get(&endpoint).bearer_auth(who).send();
    let write = |who: &str, r: i64, change: Value| {
        client
            .post(&endpoint)
            .bearer_auth(who)
            .json(&json!({"revision":r,"change":change}))
            .send()
    };
    let export = || {
        client
            .get(format!("{origin}/export"))
            .bearer_auth(&token)
            .send()
    };
    let policy = json!({"action":"policy","reference":"POL-84","identity_days":30});
    assert_eq!(
        get(&token).await.unwrap().status(),
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        write(&token, 0, policy.clone()).await.unwrap().status(),
        StatusCode::PAYMENT_REQUIRED
    );
    licenses.import(&license).await.unwrap();
    assert_eq!(
        get(&employee).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        write(&employee, 0, policy.clone()).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let mut numbers = vec![];
    for (actor, event) in [
        (owner.id(), "identity.previous"),
        (person.id, "identity.unconfirmed"),
        (person.id, "identity.other"),
        (owner.id(), "team.retained"),
    ] {
        numbers.push(
            sqlx::query_scalar::<_, i64>(
                "INSERT INTO history(actor_id,event,at,detail)
          VALUES($1,$2,now()-interval '60 days','{\"private\":\"never-export\"}') RETURNING seq",
            )
            .bind(actor)
            .bind(event)
            .fetch_one(&pool)
            .await
            .unwrap(),
        );
    }
    let hold = json!({"action":"hold","reference":"CASE-42","first_seq":numbers[0],"last_seq":numbers[2],"actor_id":owner.id(),"class":"identity"});
    assert!(
        write(&token, 0, policy.clone())
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert_eq!(
        write(&token, 0, policy).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let place = write(&token, 1, hold.clone())
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(place["result"]["records"], 1);
    let id = place["result"]["hold"].clone();
    let mut second = hold.clone();
    second["reference"] = json!("CASE-99");
    let extra = write(&token, 2, second)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let second = extra["result"]["hold"].clone();
    let key = crate::delivery::tests::test_key();
    let dest = delivery
        .configure(&origin, Format::Https, numbers[0], "fixture", &key)
        .await
        .unwrap();
    let ack = "INSERT INTO oe_audit_deliveries(destination,seq,attempts,next_at,delivered_at)
        VALUES ($1,$2,1,now(),now())";
    for seq in [numbers[0], numbers[2]] {
        sqlx::query(ack)
            .bind(dest)
            .bind(seq)
            .execute(&pool)
            .await
            .unwrap();
    }
    delivery.disable(dest).await.unwrap();
    let due = || sqlx::query("UPDATE oe_audit_retention SET next_at=now()").execute(&pool);
    due().await.unwrap();
    sqlx::query("DELETE FROM oe_entitlements")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        sweep(&site).await.unwrap_err(),
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        export().await.unwrap().status(),
        StatusCode::PAYMENT_REQUIRED
    );
    licenses.import(&license).await.unwrap();
    assert_eq!(sweep(&site).await.unwrap(), 1);
    Delivery::install(&pool).await.unwrap();
    let status = delivery.health(dest).await.unwrap();
    let health = json!(status);
    assert_eq!(health["cursor"], numbers[2]);
    assert_eq!(health["complete_through"], numbers[0]);
    assert_eq!(health["gaps"], 1);
    assert_eq!(health["unavailable"], 0);
    let projected = export().await.unwrap().json::<Value>().await.unwrap();
    assert!(projected.to_string().contains("identity.previous"));
    assert!(projected.to_string().contains("identity.unconfirmed"));
    assert!(!projected.to_string().contains("identity.other"));
    assert!(!projected.to_string().contains("never-export"));
    let fresh = delivery
        .configure(&origin, Format::Https, numbers[2], "fixture", &key)
        .await
        .unwrap();
    assert_eq!(
        json!(delivery.health(fresh).await.unwrap())["unavailable"],
        1
    );
    let raw: i64 =
        sqlx::query_scalar("SELECT count(*) FROM history WHERE detail->>'private'='never-export'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(raw, 4);
    let review = json!({"action":"review","hold":id});
    let ticket = write(&token, 3, review.clone())
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let release = |item: &Value, t: &Value| json!({"action":"release","hold":item,"reference":"RELEASE-5","review":t["result"]["review"]});
    let action = release(&id, &ticket);
    assert_eq!(
        write(&other, 3, action.clone()).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE oe_audit_release_reviews SET expires_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        write(&token, 3, action.clone()).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let ticket = write(&token, 3, review.clone())
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(
        write(&token, 3, release(&id, &ticket))
            .await
            .unwrap()
            .status()
            .is_success()
    );
    due().await.unwrap();
    assert_eq!(sweep(&site).await.unwrap(), 0);
    let body: Value = get(&token).await.unwrap().json().await.unwrap();
    assert_eq!(body["summary"]["held"], 1);
    assert_eq!(body["summary"]["awaiting_delivery"], 1);
    let reconcile = json!({"action":"reconcile","reference":"RESTORE-11"});
    let rev = write(&token, 4, json!({"action":"review","hold":second}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    sqlx::query("UPDATE oe_audit_retention SET review_required=true,revision=revision+1,stream_epoch=gen_random_uuid() WHERE singleton")
        .execute(&pool).await.unwrap();
    assert_eq!(export().await.unwrap().status(), StatusCode::CONFLICT);
    // The blocked request is local evidence in the new stream, not a successful export.
    let restored_events = || {
        sqlx::query_as::<_, (Uuid, String, Value)>(
            "SELECT e.actor_id,e.event,h.detail FROM oe_audit_evidence e
         JOIN history h USING(seq) JOIN oe_audit_retention r ON e.stream_epoch=r.stream_epoch
         WHERE e.retired_at IS NULL ORDER BY e.seq",
        )
        .fetch_all(&pool)
    };
    assert_eq!(
        restored_events().await.unwrap(),
        [(owner.id(), "admin.audit_export_withheld".into(), json!({}))]
    );
    assert!(delivery.step(fresh, &key).await.is_err());
    assert_eq!(
        write(&token, 5, release(&second, &rev))
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert!(
        write(&token, 5, reconcile)
            .await
            .unwrap()
            .status()
            .is_success()
    );
    let resumed = restored_events().await.unwrap();
    assert_eq!(resumed.len(), 2);
    assert_eq!(resumed[1].0, owner.id());
    assert_eq!(resumed[1].1, "audit.restore_reconciled");
    let exported: Vec<Value> = export().await.unwrap().json().await.unwrap();
    assert_eq!(exported[0]["event"], "audit.restore_reconciled");
    assert_eq!(exported[1]["event"], "admin.audit_export_withheld");
    assert_eq!(exported[0]["stream_epoch"], exported[1]["stream_epoch"]);
    assert_ne!(exported[1]["stream_epoch"], exported[2]["stream_epoch"]);
    assert!(!json!(exported).to_string().contains("RESTORE-11"));
    assert_eq!(
        write(&token, 6, release(&second, &rev))
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let final_rev = write(&token, 6, json!({"action":"review","hold":second}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(
        write(&token, 6, release(&second, &final_rev))
            .await
            .unwrap()
            .status()
            .is_success()
    );
    due().await.unwrap();
    assert_eq!(sweep(&site).await.unwrap(), 1);
    sqlx::query(ack)
        .bind(dest)
        .bind(numbers[1])
        .execute(&pool)
        .await
        .unwrap();
    due().await.unwrap();
    assert_eq!(sweep(&site).await.unwrap(), 1);
    let after = json!(delivery.health(dest).await.unwrap());
    assert_eq!(after["cursor"], numbers[2]);
    assert_eq!(after["complete_through"], numbers[2]);
    assert_eq!(after["gaps"], 0);
    server.abort();
}
