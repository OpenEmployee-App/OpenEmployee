//! Administrative reads and refusals before a release decision.
use super::*;

async fn read(req: RequestBuilder) -> Value {
    let res = req.send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        res.headers()[axum::http::header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("no-store")
    );
    res.json().await.unwrap()
}

impl Fixture {
    fn read(&self, path: &str, token: &str) -> RequestBuilder {
        self.http
            .get(format!("{}{}", self.url, path))
            .bearer_auth(token)
    }
    fn submit(&self, path: &str, token: &str) -> RequestBuilder {
        self.http
            .post(format!("{}{}", self.url, path))
            .bearer_auth(token)
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn all_release_routes_refuse_before_disclosing_selections_and_record_only_the_actor(
    pool: PgPool,
) {
    let mut f = Fixture::new(pool).await;
    let known = created(f.stage(&f.changes)).await;
    let owner = f.core.authenticate(&f.admin).await.unwrap();
    let employee = f
        .core
        .add_employee(&owner, "PRIVATE employee")
        .await
        .unwrap()
        .id;
    let token = f.core.employee_session(&owner, employee).await.unwrap();
    f.before = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    let detail = format!("/{known}");
    let missing = format!("/{}", Uuid::new_v4());
    let search = "/choices?q=PRIVATE";
    let apply = format!("{detail}/apply");
    let rollback = format!("{detail}/rollback");
    let request = json!({"minutes":10,"changes":f.changes});
    refused(f.read(&detail, "invalid"), StatusCode::UNAUTHORIZED).await;
    for denied in [
        f.read("", &token),
        f.read(search, &token),
        f.read(&detail, &token),
        f.read(&missing, &token),
        f.submit("", &token).json(&request),
        f.submit(&rollback, &token).json(&json!({"minutes":10})),
        f.submit(&apply, &token),
    ] {
        refused(denied, StatusCode::FORBIDDEN).await;
    }
    refused(f.read(&missing, &f.other), StatusCode::NOT_FOUND).await;
    refused(
        f.submit(&format!("{missing}/apply"), &f.other),
        StatusCode::NOT_FOUND,
    )
    .await;
    refused(
        f.submit(&format!("{missing}/rollback"), &f.other)
            .json(&json!({"minutes":10})),
        StatusCode::NOT_FOUND,
    )
    .await;
    refused(
        f.submit("", &f.admin)
            .json(&json!({"minutes":10,"changes":[]})),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(
        read(f.read("", &f.admin)).await["items"][0]["id"],
        json!(known)
    );
    assert_eq!(read(f.read(search, &f.other)).await["items"], json!([]));
    let release = read(f.read(&detail, &f.other)).await;
    assert_eq!(release["signoff"]["id"], json!(known));
    assert_eq!(release["seats"].as_array().unwrap().len(), 2);

    let (a, b, e) = (f.actor, f.second, employee);
    let expected = [
        (e, "admin.rollouts_denied"),
        (e, "admin.release_options_denied"),
        (e, "admin.rollout_denied"),
        (e, "admin.rollout_denied"),
        (e, "release.signoff_denied"),
        (e, "release.rollback_denied"),
        (e, "release.application_denied"),
        (b, "admin.rollout_denied"),
        (b, "release.application_denied"),
        (b, "release.rollback_denied"),
        (a, "release.signoff_denied"),
        (a, "admin.rollouts_viewed"),
        (b, "admin.release_options_viewed"),
        (b, "admin.rollout_viewed"),
    ];
    let events = f.events().await;
    assert_eq!(
        events
            .iter()
            .map(|(who, event, _)| (*who, event.as_str()))
            .collect::<Vec<_>>(),
        expected
    );
    assert!(events.iter().all(|(_, _, detail)| *detail == json!({})));
    f.counts(1).await;
    check_access_receipts(&f.pool, f.before, &expected, "admin.rollout_denied").await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn missing_projection_and_ending_sessions_withhold_private_release_data(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let known = created(f.stage(&f.changes)).await;
    let detail = format!("/{known}");
    let previous = f.events().await;
    sqlx::query("ALTER TABLE oe_audit_evidence ADD CONSTRAINT failed_read
      CHECK (event NOT LIKE 'admin.rollout%' AND event NOT LIKE 'admin.release_options%') NOT VALID")
        .execute(&f.pool).await.unwrap();
    for path in [
        "",
        "/choices?q=PRIVATE",
        &detail,
        &format!("/{}", Uuid::new_v4()),
    ] {
        refused(f.read(path, &f.admin), StatusCode::SERVICE_UNAVAILABLE).await;
    }
    assert_eq!(f.events().await, previous);
    sqlx::raw_sql("ALTER TABLE oe_audit_evidence DROP CONSTRAINT failed_read;
        CREATE SEQUENCE inspection_probe;
        CREATE FUNCTION delay_reads() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            PERFORM nextval('inspection_probe');
            PERFORM pg_sleep_until((SELECT max(expires_at) FROM sessions WHERE principal_id=NEW.actor_id));
            RETURN NEW;
        END $$;
        CREATE TRIGGER late_read BEFORE INSERT ON oe_audit_evidence FOR EACH ROW
            WHEN(NEW.event IN ('admin.rollout_viewed','admin.release_options_viewed','admin.rollouts_viewed'))
            EXECUTE FUNCTION delay_reads()")
        .execute(&f.pool).await.unwrap();
    sqlx::query("UPDATE sessions SET expires_at=clock_timestamp()+interval '4 seconds' WHERE principal_id=$1")
        .bind(f.second).execute(&f.pool).await.unwrap();
    let expired = |path: &str| refused(f.read(path, &f.other), StatusCode::UNAUTHORIZED);
    tokio::join!(expired(""), expired("/choices"), expired(&detail));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT last_value FROM inspection_probe")
            .fetch_one(&f.pool)
            .await
            .unwrap(),
        3
    );
    assert_eq!(f.events().await, previous);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn release_term_lapse_withholds_reads_and_changes_without_echoing_selectors(pool: PgPool) {
    let mut f = Fixture::new(pool).await;
    let known = created(f.stage(&f.changes)).await;
    let detail = format!("/{known}");
    let (key, verifier) = signer();
    let licenses = Licenses::open(f.pool.clone(), verifier).await.unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    f.before = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    sqlx::raw_sql(
        "DELETE FROM oe_entitlements;
        CREATE SEQUENCE license_probe;
        CREATE TABLE fixture_deadline(until_at timestamptz NOT NULL);
        CREATE FUNCTION await_boundary() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN PERFORM nextval('license_probe');
            PERFORM pg_sleep_until((SELECT until_at FROM fixture_deadline));
            RETURN NEW;
        END $$;
        CREATE TRIGGER late_view BEFORE INSERT ON oe_audit_evidence FOR EACH ROW
          WHEN(NEW.event='admin.rollout_viewed') EXECUTE FUNCTION await_boundary()",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    let mut short = claims(org, Utc::now());
    short.valid_until = Utc::now() + chrono::Duration::seconds(4);
    sqlx::query("INSERT INTO fixture_deadline VALUES($1)")
        .bind(short.valid_until)
        .execute(&f.pool)
        .await
        .unwrap();
    licenses.import(&issue(&key, &short)).await.unwrap();
    let status = StatusCode::PAYMENT_REQUIRED;
    refused(f.read(&detail, &f.other), status).await;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT is_called FROM license_probe")
            .fetch_one(&f.pool)
            .await
            .unwrap()
    );
    for request in [
        f.read("", &f.admin),
        f.read("/choices?q=PRIVATE", &f.admin),
        f.read(&format!("/{}", Uuid::new_v4()), &f.admin),
        f.stage(&f.changes),
        f.rollback(known),
        f.submit(&format!("{detail}/apply"), &f.other),
    ] {
        refused(request, status).await;
    }
    f.counts(1).await;
    let mut renewed = short.clone();
    renewed.revision += 1;
    renewed.valid_from = short.valid_until;
    renewed.valid_until += chrono::Duration::days(30);
    licenses.import(&issue(&key, &renewed)).await.unwrap();
    let live = read(f.read(&detail, &f.admin)).await;
    assert_eq!(live["review_required"], true);
    assert!(live["signoff"]["applied_at"].is_null());
    let (a, b) = (f.actor, f.second);
    let expected = [
        (b, "admin.rollout_withheld"),
        (a, "admin.rollouts_withheld"),
        (a, "admin.release_options_withheld"),
        (a, "admin.rollout_withheld"),
        (a, "release.signoff_withheld"),
        (b, "release.rollback_withheld"),
        (b, "release.application_withheld"),
        (a, "admin.rollout_viewed"),
    ];
    let events = f.events().await;
    assert_eq!(events.len(), expected.len());
    assert!(events.iter().all(|(_, _, detail)| *detail == json!({})));
    check_access_receipts(&f.pool, f.before, &expected, "release.application_withheld").await;
}
