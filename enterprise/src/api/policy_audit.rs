//! The retained policy remains visible to a local administrator after lapse.
//! History and publication require a current entitlement through commit.
use super::*;
use crate::{
    delivery::{Delivery, tests::check_access_receipts},
    entitlement::tests::{claims, issue, signer},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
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
    second: Uuid,
    other: String,
    employee: String,
    before: i64,
    licenses: Licenses,
    term: String,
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
        let second=sqlx::query_scalar("INSERT INTO principals(id,kind,name) VALUES(gen_random_uuid(),'admin','PRIVATE publisher') RETURNING id")
             .fetch_one(&pool).await.unwrap();
        let other = core.recovery_session(second).await.unwrap();
        let (sign, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        let term = issue(&sign, &claims(org, Utc::now()));
        licenses.import(&term).await.unwrap();
        Delivery::install(&pool).await.unwrap();
        let before = sqlx::query_scalar("SELECT max(seq) FROM history")
            .fetch_one(&pool)
            .await
            .unwrap();
        let app = crate::controls::routes(core.clone(), licenses.clone())
            .merge(
                Router::new()
                    .route("/api/v1/enterprise/audit", get(audit))
                    .with_state(Official {
                        core,
                        licenses: licenses.clone(),
                    }),
            )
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
            second,
            other,
            employee,
            before,
            licenses,
            term,
        }
    }

    fn get(&self, path: &str, token: &str) -> RequestBuilder {
        self.http
            .get(format!("{}/{path}", self.url))
            .bearer_auth(token)
    }

    fn post(&self, token: &str, body: &Value) -> RequestBuilder {
        self.http
            .post(format!("{}/policy", self.url))
            .bearer_auth(token)
            .json(body)
    }

    async fn events(&self) -> Vec<(Uuid, String, Value)> {
        sqlx::query_as("SELECT actor_id,event,detail FROM history WHERE seq>$1 ORDER BY seq")
            .bind(self.before)
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    async fn versions(&self, revision: i64) {
        let state: (i64, Vec<i64>) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM company_control_versions),
                ARRAY(SELECT policy_revision::bigint FROM seats)",
        )
        .fetch_one(&self.pool)
        .await
        .unwrap();
        assert_eq!(state, (revision, vec![revision + 1; 3]));
    }
}

async fn call(req: RequestBuilder, status: StatusCode) -> Value {
    let reply = req.send().await.unwrap();
    assert_eq!(reply.status(), status);
    assert!(
        reply.headers()[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("no-store")
    );
    if !status.is_success() {
        assert!(reply.bytes().await.unwrap().is_empty());
        return Value::Null;
    }
    reply.json().await.unwrap()
}

fn proposal(revision: i64) -> Value {
    let verifier = ed25519_dalek::SigningKey::from_bytes(&[0x32; 32]).verifying_key();
    json!({"expected_revision":revision,"rules":{
        "deny_capabilities":["PRIVATE.payment"], "require_review":["fixture.record.put"],
        "review_proof":{"provider":"PRIVATE","tenant":"PRIVATE-tenant",
        "public_key":B64.encode(verifier.as_bytes()), "capabilities":["fixture.record.put"]}
    }})
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn policy_decisions_are_reconciled_without_disclosing_the_rules(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let ok = StatusCode::OK;
    let denied = StatusCode::FORBIDDEN;
    let inactive = StatusCode::PAYMENT_REQUIRED;
    call(f.get("policy", "not-a-session"), StatusCode::UNAUTHORIZED).await;
    call(f.get("policy", &f.employee), denied).await;
    call(f.post(&f.employee, &proposal(0)), denied).await;
    assert_eq!(call(f.get("policy", &f.admin), ok).await["revision"], 0);
    assert_eq!(
        call(f.post(&f.admin, &proposal(0)), ok).await["revision"],
        1
    );
    call(f.post(&f.other, &proposal(0)), StatusCode::CONFLICT).await;
    let mut remove = json!({"expected_revision":1,"rules":{}});
    call(f.post(&f.other, &remove), StatusCode::CONFLICT).await;
    let mut invalid = proposal(1);
    invalid["remove_review_proof"] = json!(true);
    call(f.post(&f.other, &invalid), StatusCode::UNPROCESSABLE_ENTITY).await;
    f.versions(1).await;

    sqlx::query("DELETE FROM oe_entitlements")
        .execute(&f.pool)
        .await
        .unwrap();
    let retained = call(f.get("policy", &f.other), ok).await;
    assert_eq!(retained["rules"]["review_proof"]["provider"], "PRIVATE");
    call(f.get("policy/history", &f.other), inactive).await;
    remove["remove_review_proof"] = json!(true);
    call(f.post(&f.other, &remove), inactive).await;
    f.versions(1).await;
    f.licenses.import(&f.term).await.unwrap();
    let next = call(f.post(&f.other, &remove), ok).await;
    assert_eq!(next["revision"], 2);
    assert!(next["rules"].get("review_proof").is_none());
    f.versions(2).await;
    let history = call(f.get("policy/history?limit=1", &f.admin), ok).await;
    assert_eq!(history["items"][0]["created_by"], json!(f.second));
    assert_eq!(history["next_before"], 2);

    let (a, b) = (f.actor, f.second);
    let mut expected = vec![
        (a, "admin.policy_inspected"),
        (a, "policy.published"),
        (b, "policy.publication_stale"),
        (b, "policy.proof_removal_denied"),
        (b, "policy.publication_invalid"),
        (b, "admin.policy_inspected"),
        (b, "admin.policy_history_withheld"),
        (b, "policy.publication_withheld"),
        (b, "policy.published"),
        (a, "admin.policy_history_inspected"),
    ];
    let events = f.events().await;
    assert_eq!(
        events
            .iter()
            .map(|(actor, event, _)| (*actor, event.as_str()))
            .collect::<Vec<_>>(),
        expected
    );
    for (actor, event, detail) in events {
        let allowed = if event == "policy.published" {
            json!({"revision":if actor==a {1} else {2}})
        } else {
            json!({})
        };
        assert_eq!(detail, allowed);
    }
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
        assert!(!row.to_string().contains("PRIVATE"));
    }
    expected.push((a, "admin.audit_exported"));
    check_access_receipts(&f.pool, f.before, &expected, "policy.proof_removal_denied").await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn policy_projection_failure_prevents_reads_and_preserves_approval_revisions(pool: PgPool) {
    let f = Fixture::new(pool).await;
    call(f.post(&f.admin, &proposal(0)), StatusCode::OK).await;
    let before = f.events().await;
    sqlx::query(
        "ALTER TABLE oe_audit_evidence ADD CONSTRAINT policy_projection_unavailable
              CHECK (event NOT LIKE 'policy.%' AND event NOT LIKE 'admin.policy%') NOT VALID",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    for request in [
        f.get("policy", &f.admin),
        f.get("policy/history", &f.admin),
        f.post(&f.admin, &proposal(0)),
        f.post(&f.admin, &proposal(1)),
    ] {
        call(request, StatusCode::SERVICE_UNAVAILABLE).await;
    }
    assert_eq!(f.events().await, before);
    f.versions(1).await;
    sqlx::query("ALTER TABLE oe_audit_evidence DROP CONSTRAINT policy_projection_unavailable")
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(
        call(f.get("policy", &f.admin), StatusCode::OK).await["revision"],
        1
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expiry_inside_policy_projection_rolls_back_staged_rules_and_approval_invalidation(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    call(f.post(&f.admin, &proposal(0)), StatusCode::OK).await;
    sqlx::query("DELETE FROM oe_entitlements")
        .execute(&f.pool)
        .await
        .unwrap();
    let (sign, _) = signer();
    let org = f.licenses.status().await.unwrap().organization_id;
    let mut short = claims(org, Utc::now());
    // A sequence survives rollback and proves the provisional publication
    // actually reached the projection trigger before the term ended.
    sqlx::raw_sql(
        "CREATE SEQUENCE policy_probe;
            CREATE TABLE fixture_deadline(until_at timestamptz NOT NULL);
            CREATE FUNCTION hold_policy() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN
                PERFORM nextval('policy_probe');
                PERFORM pg_sleep_until((SELECT until_at FROM fixture_deadline));
                RETURN NEW;
            END $$;
            CREATE TRIGGER delay_policy BEFORE INSERT ON oe_audit_evidence
            FOR EACH ROW WHEN (NEW.event='policy.published') EXECUTE FUNCTION hold_policy()",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    short.valid_until = Utc::now() + chrono::Duration::seconds(4);
    sqlx::query("INSERT INTO fixture_deadline VALUES($1)")
        .bind(short.valid_until)
        .execute(&f.pool)
        .await
        .unwrap();
    f.licenses.import(&issue(&sign, &short)).await.unwrap();
    let remove = json!({"expected_revision":1,"rules":{},"remove_review_proof":true});
    call(f.post(&f.other, &remove), StatusCode::PAYMENT_REQUIRED).await;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT is_called FROM policy_probe")
            .fetch_one(&f.pool)
            .await
            .unwrap()
    );
    f.versions(1).await;
    let retained = call(f.get("policy", &f.other), StatusCode::OK).await;
    assert_eq!(retained["rules"]["review_proof"]["provider"], "PRIVATE");
    let events = f.events().await;
    assert_eq!(events.len(), 3);
    assert_eq!(
        events[1],
        (f.second, "policy.publication_withheld".into(), json!({}))
    );
    f.licenses.import(&f.term).await.unwrap();
    check_access_receipts(
        &f.pool,
        f.before,
        &[
            (f.actor, "policy.published"),
            (f.second, "policy.publication_withheld"),
            (f.second, "admin.policy_inspected"),
        ],
        "policy.publication_withheld",
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn session_expiry_during_projection_prevents_rule_disclosure_or_change(pool: PgPool) {
    let f = Fixture::new(pool).await;
    call(f.post(&f.admin, &proposal(0)), StatusCode::OK).await;
    let before = f.events().await;
    // Both sessions remain valid at admission, then expire while their
    // tentative reads and updates are held at the audit projection.
    sqlx::raw_sql("CREATE SEQUENCE session_probe;
            CREATE FUNCTION hold_session() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN
                PERFORM nextval('session_probe');
                PERFORM pg_sleep_until((SELECT max(expires_at) FROM sessions WHERE principal_id=NEW.actor_id));
                RETURN NEW;
            END $$;
            CREATE TRIGGER delay_session BEFORE INSERT ON oe_audit_evidence
            FOR EACH ROW WHEN (NEW.event IN ('policy.published','admin.policy_inspected'))
            EXECUTE FUNCTION hold_session()")
        .execute(&f.pool).await.unwrap();
    sqlx::query(
        "UPDATE sessions SET expires_at=clock_timestamp()+interval '4 seconds'
                WHERE principal_id IN ($1,$2)",
    )
    .bind(f.actor)
    .bind(f.second)
    .execute(&f.pool)
    .await
    .unwrap();
    let change = json!({"expected_revision":1,"rules":{},"remove_review_proof":true});
    tokio::join!(
        call(f.get("policy", &f.admin), StatusCode::UNAUTHORIZED),
        call(f.post(&f.other, &change), StatusCode::UNAUTHORIZED)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT last_value FROM session_probe")
            .fetch_one(&f.pool)
            .await
            .unwrap(),
        2
    );
    assert_eq!(f.events().await, before);
    f.versions(1).await;
}
