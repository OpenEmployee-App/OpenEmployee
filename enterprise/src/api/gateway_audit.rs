//! Gateway credentials are not people. Only an authenticated human can make an
//! attributable administrative decision or inspect the service inventory.
use super::*;
use crate::{
    delivery::{Delivery, tests::check_access_receipts},
    entitlement::tests::{claims, issue, signer},
};
use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};
use sqlx::PgPool;

struct Fixture {
    pool: PgPool,
    admin: String,
    actor: Uuid,
    employee: String,
    person: Uuid,
    profile: Uuid,
    before: i64,
    root: String,
    http: Client,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: PgPool) -> Self {
        let core = Store::from_pool(pool.clone()).await.unwrap();
        let admin = core
            .bootstrap("PRIVATE company", "PRIVATE admin")
            .await
            .unwrap();
        let user = core.authenticate(&admin).await.unwrap();
        let actor = user.id();
        let person = core
            .add_employee(&user, "PRIVATE operator")
            .await
            .unwrap()
            .id;
        let employee = core.employee_session(&user, person).await.unwrap();
        let profile = core.register_model(&user, serde_json::from_value(json!({"profile":{
            "label":"PRIVATE provider","model":"fixture","endpoint":"http://127.0.0.1:8000/v1",
            "data":{"scope":"all_authorized"},"max_call_micros":10
        }})).unwrap(), None).await.unwrap().id;
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        licenses
            .import(&issue(&issuer, &claims(org, Utc::now())))
            .await
            .unwrap();
        Delivery::install(&pool).await.unwrap();
        let before = sqlx::query_scalar("SELECT max(seq) FROM history")
            .fetch_one(&pool)
            .await
            .unwrap();
        let app = openemployee::fixture_api(core.clone())
            .merge(
                Router::new()
                    .route("/api/v1/enterprise/audit", get(audit))
                    .with_state(Official {
                        core,
                        licenses: licenses.clone(),
                    }),
            )
            .route_layer(middleware::from_fn_with_state(
                licenses,
                identity_session_guard,
            ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = Client::builder().no_proxy().build().unwrap();
        Self {
            pool,
            admin,
            actor,
            employee,
            person,
            profile,
            before,
            root,
            http,
            server,
        }
    }

    fn services(&self) -> String {
        format!("{}/gateway/services", self.root)
    }

    fn registration(&self, token: &str, expires: DateTime<Utc>, profile: Uuid) -> RequestBuilder {
        self.http.post(self.services()).bearer_auth(token).json(&json!({
            "label":"PRIVATE client","expires_at":expires,
            "requests_per_minute":20,"daily_ceiling":200,"daily_tokens":500,"max_output_tokens":20,
            "models":[{"alias":"private-alias","operation":"chat","profile_id":profile}]
        }))
    }

    async fn create(&self) -> Uuid {
        let receipt = call(
            self.registration(
                &self.admin,
                Utc::now() + chrono::Duration::hours(2),
                self.profile,
            ),
            StatusCode::OK,
        )
        .await;
        serde_json::from_value(receipt["id"].clone()).unwrap()
    }

    async fn history(&self) -> Vec<(Uuid, String, Value)> {
        sqlx::query_as("SELECT actor_id,event,detail FROM history WHERE seq>$1 ORDER BY seq")
            .bind(self.before)
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }
}

async fn call(request: RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), expected);
    assert!(
        response.headers()[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("no-store")
    );
    if expected == StatusCode::NO_CONTENT {
        assert!(response.bytes().await.unwrap().is_empty());
        return Value::Null;
    }
    let body: Value = response.json().await.unwrap();
    if !expected.is_success() {
        assert!(!body.to_string().contains("PRIVATE") && !body.to_string().contains("oeg_"));
    }
    body
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn gateway_inventory_and_key_decisions_reach_both_receivers_without_credentials(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    let list = |token: &str| f.http.get(f.services()).bearer_auth(token);
    call(list("unrecognized"), StatusCode::UNAUTHORIZED).await;
    call(list(&f.employee), StatusCode::FORBIDDEN).await;
    let expiry = Utc::now() + chrono::Duration::hours(1);
    call(
        f.registration(&f.employee, expiry, f.profile),
        StatusCode::FORBIDDEN,
    )
    .await;
    call(
        f.registration(&f.admin, expiry, Uuid::new_v4()),
        StatusCode::FORBIDDEN,
    )
    .await;
    call(
        f.registration(
            &f.admin,
            Utc::now() - chrono::Duration::minutes(1),
            f.profile,
        ),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let service = f.create().await;
    let url = format!("{}/{service}", f.services());
    let issue = |token: &str, until: DateTime<Utc>| {
        f.http
            .post(format!("{url}/keys"))
            .bearer_auth(token)
            .json(&json!({"expires_at":until}))
    };
    call(issue(&f.employee, expiry), StatusCode::FORBIDDEN).await;
    call(
        issue(&f.admin, Utc::now() - chrono::Duration::minutes(1)),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let result = call(issue(&f.admin, expiry), StatusCode::OK).await;
    let id: Uuid = serde_json::from_value(result["id"].clone()).unwrap();
    let secret = result["secret"].as_str().unwrap();
    call(list(secret), StatusCode::UNAUTHORIZED).await;
    let inventory = call(list(&f.admin), StatusCode::OK).await;
    assert_eq!(inventory["items"].as_array().unwrap().len(), 1);
    assert_eq!(inventory["items"][0]["keys"][0]["id"], json!(id));
    assert!(!inventory.to_string().contains(secret));
    let revoke = |who: &str| f.http.delete(format!("{url}/keys/{id}")).bearer_auth(who);
    call(revoke(&f.employee), StatusCode::FORBIDDEN).await;
    call(
        f.http
            .delete(format!("{url}/keys/{}", Uuid::new_v4()))
            .bearer_auth(&f.admin),
        StatusCode::NOT_FOUND,
    )
    .await;
    let remove = || call(revoke(&f.admin), StatusCode::NO_CONTENT);
    tokio::join!(remove(), remove());
    let retire = || f.http.delete(&url).bearer_auth(&f.admin);
    call(retire(), StatusCode::NO_CONTENT).await;
    call(retire(), StatusCode::NO_CONTENT).await;
    call(issue(&f.admin, expiry), StatusCode::UNPROCESSABLE_ENTITY).await;
    let later = call(list(&f.admin), StatusCode::OK).await;
    assert!(later["items"][0]["revoked_at"].is_string());
    assert!(later["items"][0]["keys"][0]["revoked_at"].is_string());

    let (a, u) = (f.actor, f.person);
    let mut expected = vec![
        (u, "gateway.services_inspection_denied"),
        (u, "gateway.service_creation_denied"),
        (a, "gateway.service_creation_denied"),
        (a, "gateway.service_creation_expired"),
        (a, "gateway.service_created"),
        (u, "gateway.key_issue_denied"),
        (a, "gateway.key_issue_expired"),
        (a, "gateway.key_issued"),
        (a, "gateway.services_inspected"),
        (u, "gateway.revoke_denied"),
        (a, "gateway.revoke_denied"),
        (a, "gateway.revoked"),
        (a, "gateway.already_revoked"),
        (a, "gateway.revoked"),
        (a, "gateway.already_revoked"),
        (a, "gateway.key_issue_denied"),
        (a, "gateway.services_inspected"),
    ];
    let rows = f.history().await;
    assert_eq!(
        rows.iter()
            .map(|(actor, event, _)| (*actor, event.as_str()))
            .collect::<Vec<_>>(),
        expected
    );
    let mut revoked = [Some(id), Some(id), None, None].into_iter();
    for (_, event, detail) in &rows {
        let allowed = match event.as_str() {
            "gateway.service_created" => json!({"id":service}),
            "gateway.key_issued" => json!({"service":service,"key":id,"expires_at":expiry}),
            "gateway.revoked" | "gateway.already_revoked" => {
                json!({"service":service,"key":revoked.next().unwrap()})
            }
            _ => json!({}),
        };
        assert_eq!(*detail, allowed);
    }
    assert_eq!(revoked.len(), 0);
    let page = call(
        f.http
            .get(format!("{}/enterprise/audit", f.root))
            .bearer_auth(&f.admin),
        StatusCode::OK,
    )
    .await;
    let events: Vec<_> = page
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .filter(|r| r["seq"].as_i64().unwrap() > f.before)
        .collect();
    assert_eq!(events.len(), expected.len());
    for (row, (actor, name)) in events.iter().zip(&expected) {
        assert_eq!(row["actor_id"], json!(actor));
        assert_eq!(row["event"], *name);
        assert_eq!(row["class"], "company");
        assert!(row["task_id"].is_null() && row.get("detail").is_none());
        assert_eq!(row.as_object().unwrap().len(), 9);
        for marker in [
            "PRIVATE",
            "private-alias",
            secret,
            &service.to_string(),
            &id.to_string(),
            &f.profile.to_string(),
        ] {
            assert!(!row.to_string().contains(marker));
        }
    }
    expected.push((a, "admin.audit_exported"));
    check_access_receipts(&f.pool, f.before, &expected, "gateway.key_issue_expired").await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn gateway_projection_failure_withholds_inventory_and_rolls_back_credentials(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let service = f.create().await;
    let url = format!("{}/{service}", f.services());
    let before = f.history().await;
    sqlx::query(
        "ALTER TABLE oe_audit_evidence ADD CONSTRAINT fixture_unavailable
         CHECK (event NOT LIKE 'gateway.%') NOT VALID",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    let blocked = StatusCode::SERVICE_UNAVAILABLE;
    for request in [
        f.http.get(f.services()).bearer_auth(&f.admin),
        f.http.get(f.services()).bearer_auth(&f.employee),
        f.http
            .post(format!("{url}/keys"))
            .bearer_auth(&f.admin)
            .json(&json!({"expires_at":Utc::now()+chrono::Duration::hours(1)})),
        f.http.delete(&url).bearer_auth(&f.admin),
    ] {
        let error = call(request, blocked).await;
        assert_eq!(error["error"]["code"], "storage_unavailable");
        assert!(error.get("items").is_none() && error.get("secret").is_none());
    }
    assert_eq!(f.history().await, before);
    sqlx::query("ALTER TABLE oe_audit_evidence DROP CONSTRAINT fixture_unavailable")
        .execute(&f.pool)
        .await
        .unwrap();
    let result = call(
        f.http.get(f.services()).bearer_auth(&f.admin),
        StatusCode::OK,
    )
    .await;
    assert_eq!(result["items"][0]["keys"], json!([]));
    assert!(result["items"][0]["revoked_at"].is_null());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn key_expiring_while_its_success_is_projected_never_leaves_a_credential(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let service = f.create().await;
    // Sequence allocation survives rollback, proving the tentative success
    // reached projection before the real database clock crossed the deadline.
    sqlx::raw_sql(
        "CREATE SEQUENCE expiry_probe;
         CREATE FUNCTION await_key_deadline() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           PERFORM nextval('expiry_probe');
           PERFORM pg_sleep_until((SELECT expires_at FROM gateway_keys));
           RETURN NEW;
         END $$;
         CREATE TRIGGER delay_key BEFORE INSERT ON oe_audit_evidence
         FOR EACH ROW WHEN (NEW.event='gateway.key_issued') EXECUTE FUNCTION await_key_deadline()",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    let deadline: DateTime<Utc> =
        sqlx::query_scalar("SELECT clock_timestamp()+interval '3 seconds'")
            .fetch_one(&f.pool)
            .await
            .unwrap();
    let error = call(
        f.http
            .post(format!("{}/{service}/keys", f.services()))
            .bearer_auth(&f.admin)
            .json(&json!({"expires_at":deadline})),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert!(error.get("secret").is_none());
    let proof: (bool, i64) =
        sqlx::query_as("SELECT is_called,(SELECT count(*) FROM gateway_keys) FROM expiry_probe")
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(proof, (true, 0));
    let history = f.history().await;
    assert_eq!(history.len(), 2);
    assert_eq!(
        history[1],
        (f.actor, "gateway.key_issue_expired".into(), json!({}))
    );
    let _ = call(
        f.http.get(f.services()).bearer_auth(&f.admin),
        StatusCode::OK,
    )
    .await;
    check_access_receipts(
        &f.pool,
        f.before,
        &[
            (f.actor, "gateway.service_created"),
            (f.actor, "gateway.key_issue_expired"),
            (f.actor, "gateway.services_inspected"),
        ],
        "gateway.key_issue_expired",
    )
    .await;
}
