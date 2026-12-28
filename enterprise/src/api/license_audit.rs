//! Exercise the local recovery path even with no active Enterprise term.
use super::*;
use crate::{
    delivery::{Delivery, tests::check_access_receipts},
    entitlement::{
        Claims,
        tests::{claims, issue, signer},
    },
};
use chrono::Duration;
use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};
use sqlx::PgPool;

struct Fixture {
    pool: PgPool,
    url: String,
    http: Client,
    server: tokio::task::JoinHandle<()>,
    actor: Uuid,
    admin: String,
    person: Uuid,
    employee: String,
    before: i64,
    licenses: Licenses,
    original: Claims,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: PgPool) -> Self {
        let core = Store::from_pool(pool.clone()).await.unwrap();
        let admin = core.seed_fixture().await.unwrap().admin_token;
        let operator = core.authenticate(&admin).await.unwrap();
        let actor = operator.id();
        let person = core
            .add_employee(&operator, "PRIVATE employee")
            .await
            .unwrap()
            .id;
        let employee = core.employee_session(&operator, person).await.unwrap();
        let (_, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        let original = claims(org, Utc::now());
        Delivery::install(&pool).await.unwrap();
        let before = sqlx::query_scalar("SELECT max(seq) FROM history")
            .fetch_one(&pool)
            .await
            .unwrap();
        let app = license_routes()
            .route("/api/v1/enterprise/audit", get(audit))
            .layer(DefaultBodyLimit::max(16_384))
            .with_state(Official {
                core,
                licenses: licenses.clone(),
            })
            .route_layer(middleware::from_fn_with_state(
                licenses.clone(),
                identity_session_guard,
            ));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/api/v1/enterprise", socket.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let http = Client::builder().no_proxy().build().unwrap();
        Self {
            pool,
            url,
            http,
            server,
            actor,
            admin,
            person,
            employee,
            before,
            licenses,
            original,
        }
    }

    fn get(&self, path: &str, token: &str) -> RequestBuilder {
        self.http
            .get(format!("{}/{path}", self.url))
            .bearer_auth(token)
    }

    fn post(&self, token: &str) -> RequestBuilder {
        self.http
            .post(format!("{}/license", self.url))
            .bearer_auth(token)
    }

    fn import(&self, term: &Claims) -> RequestBuilder {
        self.post(&self.admin).json(&json!({"key":signed(term)}))
    }

    async fn events(&self) -> Vec<(Uuid, String)> {
        let rows: Vec<(Uuid, String, bool)> = sqlx::query_as(
            "SELECT actor_id,event,detail='{}'::jsonb AND task_id IS NULL FROM history
             WHERE seq>$1 ORDER BY seq",
        )
        .bind(self.before)
        .fetch_all(&self.pool)
        .await
        .unwrap();
        rows.into_iter()
            .map(|(id, event, redacted)| {
                assert!(redacted);
                (id, event)
            })
            .collect()
    }
}

fn signed(term: &Claims) -> String {
    issue(&signer().0, term)
}

async fn call(req: RequestBuilder, status: StatusCode) -> Value {
    let reply = req.send().await.unwrap();
    assert_eq!(reply.status(), status);
    if !status.is_success() {
        assert!(reply.bytes().await.unwrap().is_empty());
        return Value::Null;
    }
    assert_eq!(reply.headers()[header::CACHE_CONTROL], "no-store");
    reply.json().await.unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn imports_and_inspections_are_redacted_and_reconciled_at_both_receivers(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let ok = StatusCode::OK;
    let denied = StatusCode::FORBIDDEN;
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    let current = signed(&f.original);
    call(f.get("license", "not-a-session"), StatusCode::UNAUTHORIZED).await;
    call(
        f.post("not-a-session").json(&json!({"key":current})),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    call(f.get("license", &f.employee), denied).await;
    call(f.get("seat-coverage", &f.employee), denied).await;
    call(f.post(&f.employee).json(&json!({"key":current})), denied).await;
    assert_eq!(
        call(f.get("license", &f.admin), ok).await["state"],
        "unlicensed"
    );
    assert_eq!(
        call(f.get("seat-coverage", &f.admin), ok).await["excluded_replay"],
        3
    );

    call(
        f.post(&f.admin).json(&json!({"key":"PRIVATE-unsigned"})),
        invalid,
    )
    .await;
    call(
        f.post(&f.admin)
            .json(&json!({"key":current,"PRIVATE":true})),
        invalid,
    )
    .await;
    call(
        f.post(&f.admin)
            .header(header::CONTENT_TYPE, "application/json")
            .body("{"),
        StatusCode::BAD_REQUEST,
    )
    .await;
    call(
        f.post(&f.admin).json(&json!({"key":"a".repeat(16_384)})),
        StatusCode::PAYLOAD_TOO_LARGE,
    )
    .await;
    call(f.import(&claims(Uuid::new_v4(), Utc::now())), invalid).await;
    let expired = claims(f.original.organization_id, Utc::now() - Duration::days(31));
    call(f.import(&expired), invalid).await;
    assert!(f.licenses.status().await.unwrap().effective.is_none());

    assert_eq!(call(f.import(&f.original), ok).await["state"], "active");
    call(
        f.post(&f.admin)
            .json(&json!({"key":format!("  {current}\n")})),
        ok,
    )
    .await;
    let mut replacement = f.original.clone();
    replacement.valid_until -= Duration::days(1);
    call(f.import(&replacement), StatusCode::CONFLICT).await;
    call(
        f.import(&claims(f.original.organization_id, Utc::now())),
        StatusCode::CONFLICT,
    )
    .await;
    assert!(f.licenses.require().await.unwrap() == f.original);
    let renewal = Claims {
        revision: 2,
        valid_from: f.original.valid_until,
        valid_until: f.original.valid_until + Duration::days(31),
        ..f.original.clone()
    };
    assert_eq!(call(f.import(&renewal), ok).await["pending"]["revision"], 2);
    let status = call(f.get("license", &f.admin), ok).await;
    assert_eq!(status["effective"]["revision"], 1);
    assert_eq!(status["pending"]["revision"], 2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM oe_entitlements")
            .fetch_one(&f.pool)
            .await
            .unwrap(),
        2
    );

    let (a, e) = (f.actor, f.person);
    let mut expected = vec![
        (e, "license.inspection_denied"),
        (e, "license.coverage_denied"),
        (e, "license.import_denied"),
        (a, "admin.license_inspected"),
        (a, "admin.seat_coverage_inspected"),
        (a, "license.import_invalid"),
        (a, "license.import_invalid"),
        (a, "license.import_invalid"),
        (a, "license.import_invalid"),
        (a, "license.import_invalid"),
        (a, "license.import_expired"),
        (a, "license.imported"),
        (a, "license.import_duplicate"),
        (a, "license.import_conflict"),
        (a, "license.import_conflict"),
        (a, "license.imported"),
        (a, "admin.license_inspected"),
    ];
    let events = f.events().await;
    assert_eq!(
        events
            .iter()
            .map(|(actor, event)| (*actor, event.as_str()))
            .collect::<Vec<_>>(),
        expected
    );
    let page = call(f.get("audit", &f.admin), ok).await;
    let kept: Vec<_> = page
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .filter(|v| v["seq"].as_i64().unwrap() > f.before)
        .collect();
    assert_eq!(kept.len(), expected.len());
    for (row, (actor, event)) in kept.iter().zip(&expected) {
        assert_eq!(row["actor_id"], json!(actor));
        assert_eq!(row["event"], *event);
        assert_eq!(row["class"], "company");
        assert!(row.get("detail").is_none() && row["task_id"].is_null());
        assert_eq!(row.as_object().unwrap().len(), 9);
    }
    expected.push((a, "admin.audit_exported"));
    check_access_receipts(&f.pool, f.before, &expected, "license.import_duplicate").await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expiry_during_projection_never_installs_a_term_or_records_a_false_success(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.licenses.import(&signed(&f.original)).await.unwrap();
    sqlx::raw_sql(
        "CREATE SEQUENCE import_probe;
         CREATE TABLE fixture_deadline(until_at timestamptz NOT NULL);
         CREATE FUNCTION hold_license() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
            PERFORM nextval('import_probe');
            PERFORM pg_sleep_until((SELECT until_at FROM fixture_deadline));
            RETURN NEW;
         END $$;
         CREATE TRIGGER delay_license BEFORE INSERT ON oe_audit_evidence
         FOR EACH ROW WHEN (NEW.event='license.imported') EXECUTE FUNCTION hold_license()",
    )
    .execute(&f.pool)
    .await
    .unwrap();

    // Roll back just the staged grant and receipt on a late file expiry.
    let mut incoming = Claims {
        revision: 2,
        valid_until: Utc::now() + Duration::seconds(4),
        ..f.original.clone()
    };
    sqlx::query("INSERT INTO fixture_deadline VALUES($1)")
        .bind(incoming.valid_until)
        .execute(&f.pool)
        .await
        .unwrap();
    call(f.import(&incoming), StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(f.licenses.require().await.unwrap() == f.original);
    assert_eq!(
        f.events().await,
        vec![(f.actor, "license.import_expired".into())]
    );

    // An expired caller cannot be used to attribute a fresh refusal, either.
    let end: DateTime<Utc> = sqlx::query_scalar(
        "UPDATE sessions SET expires_at=clock_timestamp()+interval '4 seconds'
        WHERE principal_id=$1 RETURNING expires_at",
    )
    .bind(f.actor)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE fixture_deadline SET until_at=$1")
        .bind(end)
        .execute(&f.pool)
        .await
        .unwrap();
    incoming.valid_until = f.original.valid_until + Duration::days(1);
    call(f.import(&incoming), StatusCode::UNAUTHORIZED).await;
    call(f.get("license", &f.admin), StatusCode::UNAUTHORIZED).await;
    assert!(f.licenses.require().await.unwrap() == f.original);
    assert_eq!(
        f.events().await,
        vec![(f.actor, "license.import_expired".into())]
    );
    // Sequences survive rollback: both attempts really reached projection.
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT last_value FROM import_probe")
            .fetch_one(&f.pool)
            .await
            .unwrap(),
        2
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn failed_projection_retains_grants_and_allows_offline_recovery(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let ok = StatusCode::OK;
    call(f.import(&f.original), ok).await;
    let until: DateTime<Utc> = sqlx::query_scalar(
        "UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1 RETURNING expires_at",
    )
    .bind(f.person)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    let shorter = Claims {
        revision: 2,
        valid_until: Utc::now() + Duration::minutes(5),
        ..f.original.clone()
    };
    assert!(until > shorter.valid_until);
    let before = f.events().await;
    sqlx::query(
        "ALTER TABLE oe_audit_evidence ADD CONSTRAINT offline_projection CHECK(false) NOT VALID",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    for req in [
        f.get("license", &f.admin),
        f.get("seat-coverage", &f.admin),
        f.import(&shorter),
        f.import(&f.original),
        f.post(&f.admin).json(&json!({"key":"PRIVATE"})),
    ] {
        call(req, StatusCode::SERVICE_UNAVAILABLE).await;
    }
    assert_eq!(f.events().await, before);
    assert!(f.licenses.require().await.unwrap() == f.original);
    let end = || {
        sqlx::query_scalar::<_, DateTime<Utc>>(
            "SELECT expires_at FROM sessions WHERE principal_id=$1",
        )
        .bind(f.person)
        .fetch_one(&f.pool)
    };
    assert_eq!(end().await.unwrap(), until);
    // The local command has no authenticated web actor or delivery dependency.
    f.licenses.import(&signed(&shorter)).await.unwrap();
    assert!(f.licenses.require().await.unwrap() == shorter);
    assert!(end().await.unwrap() <= shorter.valid_until);
    assert_eq!(f.events().await, before);
    sqlx::query("ALTER TABLE oe_audit_evidence DROP CONSTRAINT offline_projection")
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(
        call(f.get("license", &f.admin), ok).await["effective"]["revision"],
        2
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn restore_pause_survives_expiry_contention_and_local_renewal(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let ok = StatusCode::OK;
    let past = claims(f.original.organization_id, Utc::now() - Duration::days(31));
    // Model a restored database containing a correctly signed historical file.
    sqlx::query(
        "INSERT INTO oe_entitlements(organization_id,license_id,revision,token)
        VALUES($1,$2,1,$3)",
    )
    .bind(past.organization_id)
    .bind(past.license_id)
    .bind(signed(&past))
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::raw_sql(
        "UPDATE oe_audit_retention SET review_required=true;
        UPDATE seats SET paused=true,mode='supervised'",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    assert_eq!(
        call(f.get("license", &f.admin), ok).await["state"],
        "expired"
    );
    assert_eq!(
        call(f.get("seat-coverage", &f.admin), ok).await["paused_production"],
        3
    );
    call(f.get("audit", &f.admin), StatusCode::PAYMENT_REQUIRED).await;
    call(f.import(&past), StatusCode::UNPROCESSABLE_ENTITY).await;

    // A separate authorization currently holds the shared license lock.
    let mut held = f.pool.begin().await.unwrap();
    lock_decision(&mut held).await.unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        call(f.import(&f.original), StatusCode::CONFLICT),
    )
    .await
    .unwrap();
    held.rollback().await.unwrap();
    assert_eq!(
        f.licenses.status().await.unwrap().state,
        crate::licenses::State::Expired
    );

    let restored = call(f.import(&f.original), ok).await;
    assert_eq!(restored["state"], "active");
    assert_eq!(restored["seat_coverage"]["paused_production"], 3);
    call(f.get("audit", &f.admin), StatusCode::CONFLICT).await;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT review_required FROM oe_audit_retention")
            .fetch_one(&f.pool)
            .await
            .unwrap()
    );
    let a = f.actor;
    assert_eq!(
        f.events().await,
        vec![
            (a, "admin.license_inspected".into()),
            (a, "admin.seat_coverage_inspected".into()),
            (a, "license.import_expired".into()),
            (a, "license.import_busy".into()),
            (a, "license.imported".into()),
            (a, "admin.audit_export_withheld".into()),
        ]
    );
}
