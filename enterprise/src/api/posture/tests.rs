use super::*;
use crate::{
    delivery::Delivery,
    entitlement::tests::{claims, issue, signer},
    licenses::Licenses,
};
use ed25519_dalek::{Signer, SigningKey};
use openemployee_store::{Step, Store};
use serde_json::Value;

mod audit;
mod boundaries;
mod delayed;
mod turnover;

struct Fixture {
    pool: PgPool,
    store: Store,
    token: String,
    other: String,
    base: String,
    seat: Uuid,
    device: Uuid,
    key: SigningKey,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: PgPool) -> Self {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let seeded = store.seed_fixture().await.unwrap();
        let token = seeded.admin_token;
        let admin = store.authenticate(&token).await.unwrap();
        let other = format!("oe_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let second = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO principals(id,kind,name) VALUES($1,'admin','Other administrator')",
        )
        .bind(second)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO sessions(digest,principal_id,expires_at) VALUES($1,$2,clock_timestamp()+interval '30 minutes')")
            .bind(Sha256::digest(other.as_bytes()).to_vec()).bind(second).execute(&pool).await.unwrap();
        for id in [admin.id(), second] {
            super::super::access_reviews::tests::enroll(&pool, id).await;
        }
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        licenses
            .import(&issue(&issuer, &claims(org, Utc::now())))
            .await
            .unwrap();
        Delivery::install(&pool).await.unwrap();
        install(&pool).await.unwrap();
        let app = routes()
            .with_state(Official {
                core: store.clone(),
                licenses: licenses.clone(),
            })
            .merge(crate::controls::routes(store.clone(), licenses));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!(
            "http://{}/api/v1/enterprise",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let f = Self {
            pool,
            store,
            token,
            other,
            base,
            seat: seeded.seats[0],
            device: Uuid::new_v4(),
            key: SigningKey::from_bytes(&[0x47; 32]),
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            server,
        };
        f.publish(0).await;
        f
    }

    async fn publish(&self, revision: i64) {
        let response=self.client.post(format!("{}/policy",self.base)).bearer_auth(&self.token)
            .json(&json!({"expected_revision":revision,"rules":{"require_review":["fixture.record.put"],
                "review_proof":{"provider":"fleet","tenant":"north","public_key":B64.encode(self.key.verifying_key().as_bytes()),
                    "capabilities":["fixture.record.put"]}}})).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    async fn context(&self, token: &str) -> Value {
        self.client
            .post(format!("{}/posture", self.base))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }
    fn signal(&self, context: &Value, verdict: &str) -> Value {
        let now = Utc::now();
        json!({"provider":context["provider"],"tenant":context["tenant"],"actor":context["actor"],
               "organization":context["organization"],"policy_revision":context["policy_revision"],
               "challenge":context["challenge"],"device":self.device,"observed_at":now,
               "expires_at":now+Duration::seconds(240),"verdict":verdict})
    }
    fn envelope(&self, signal: &Value) -> Value {
        let payload = B64.encode(serde_json::to_vec(signal).unwrap());
        let sig = self
            .key
            .sign(format!("openemployee-posture-v1.{payload}").as_bytes());
        json!({"payload":payload,"signature":B64.encode(sig.to_bytes())})
    }
    async fn deliver(&self, envelope: Value) -> StatusCode {
        self.client
            .post(format!("{}/posture/signals", self.base))
            .json(&envelope)
            .send()
            .await
            .unwrap()
            .status()
    }
    async fn send(&self, context: &Value, verdict: &str) {
        assert_eq!(
            self.deliver(self.envelope(&self.signal(context, verdict)))
                .await,
            StatusCode::NO_CONTENT
        );
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn a_live_device_hold_fences_an_exact_approval_until_independent_release(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let actor = f.store.authenticate(&f.token).await.unwrap();
    let task=f.store.submit(&actor,f.seat,"Match invoice",json!({
        "resource":"demo/billing/proof","field":"status","value":"matched","expected_revision":0
    }),"proof").await.unwrap();
    assert_eq!(
        f.store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    let proposal = f
        .store
        .detail(&actor, task.id)
        .await
        .unwrap()
        .review
        .unwrap();
    assert!(proposal.requires_session_proof);
    let approve = || f.store.approve(&actor, proposal.id, &proposal.digest);
    let context = f.context(&f.token).await;
    assert!(approve().await.is_err());
    f.send(&context, "compliant").await;
    approve().await.unwrap();
    assert!(f.context(&f.token).await["valid_until"].is_string());
    assert!(f.context(&f.other).await["valid_until"].is_null());
    let mut risk = f.signal(&context, "noncompliant");
    risk["actor"] = Value::Null;
    risk["challenge"] = Value::Null;
    assert_eq!(f.deliver(f.envelope(&risk)).await, StatusCode::NO_CONTENT);
    assert_eq!(
        f.store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM attempts")
            .fetch_one(&f.pool)
            .await
            .unwrap(),
        0
    );
    f.send(&context, "compliant").await;
    assert!(approve().await.is_err());
    let holds: Value = f
        .client
        .get(format!("{}/posture/holds", f.base))
        .bearer_auth(&f.other)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let hold = &holds["items"][0];
    assert_eq!(hold["can_release"], true);
    let url = format!(
        "{}/posture/holds/{}/release",
        f.base,
        hold["id"].as_str().unwrap()
    );
    let release = |token: &str| {
        f.client
            .post(&url)
            .bearer_auth(token)
            .json(&json!({"revision":hold["revision"],"reference":"case-18"}))
            .send()
    };
    assert_eq!(release(&f.token).await.unwrap().status(), STALE);
    assert_eq!(
        release(&f.other).await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(release(&f.other).await.unwrap().status(), STALE);
    assert!(approve().await.is_err());
    let fresh = f.context(&f.token).await;
    assert_ne!(context["challenge"], fresh["challenge"]);
    assert!(fresh["valid_until"].is_null());
    f.send(&fresh, "compliant").await;
    approve().await.unwrap();
    assert!(
        matches!(f.store.fixture_step().await.unwrap(),Step::Verified{task_id,..} if task_id==task.id)
    );
    assert_eq!(
        f.store
            .detail(&actor, task.id)
            .await
            .unwrap()
            .receipts
            .len(),
        1
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn only_current_signed_session_evidence_counts(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let context = f.context(&f.token).await;
    let original = f.signal(&context, "compliant");
    let mut bad = f.envelope(&original);
    bad["payload"] = json!(B64.encode(b"{}"));
    assert_eq!(f.deliver(bad).await, DENIED);
    for (field, value, expected) in [
        ("actor", json!(Uuid::new_v4()), STALE),
        ("organization", json!(Uuid::new_v4()), DENIED),
        ("challenge", json!(Uuid::new_v4()), STALE),
        ("tenant", json!("other"), INVALID),
        ("provider", json!("other"), INVALID),
        (
            "expires_at",
            json!(Utc::now() + Duration::minutes(8)),
            INVALID,
        ),
        ("verdict", json!("unknown-type"), INVALID),
    ] {
        let mut signal = original.clone();
        signal[field] = value;
        assert_eq!(f.deliver(f.envelope(&signal)).await, expected, "{field}");
    }
    assert!(f.context(&f.token).await["valid_until"].is_null());
    assert_eq!(
        f.deliver(f.envelope(&original)).await,
        StatusCode::NO_CONTENT
    );
    let mut denied = original.clone();
    denied["verdict"] = json!("unknown");
    assert_eq!(f.deliver(f.envelope(&denied)).await, StatusCode::NO_CONTENT);
    assert_eq!(f.deliver(f.envelope(&original)).await, STALE);
    assert!(f.context(&f.token).await["valid_until"].is_null());
    f.send(&context, "compliant").await;
    assert!(f.context(&f.token).await["valid_until"].is_string());
    f.publish(1).await;
    assert_eq!(
        f.deliver(f.envelope(&f.signal(&context, "compliant")))
            .await,
        DENIED
    );
    let updated = f.context(&f.token).await;
    assert_ne!(updated["challenge"], context["challenge"]);
    assert!(updated["valid_until"].is_null());
    f.send(&updated, "compliant").await;
    sqlx::query("UPDATE oe_audit_retention SET stream_epoch=gen_random_uuid()")
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(f.context(&f.token).await["valid_until"].is_null());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn expired_proof_and_an_older_editor_cannot_remove_the_condition(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let context = f.context(&f.token).await;
    f.send(&context, "compliant").await;
    let sign_in = f.context(&f.token).await;
    assert!(sign_in["valid_until"].is_string());
    let policy = format!("{}/policy", f.base);
    let mut update =
        json!({"expected_revision":1,"rules":{"require_review":["fixture.record.put"]}});
    let submit = |body: &Value| {
        f.client
            .post(&policy)
            .bearer_auth(&f.token)
            .json(body)
            .send()
    };
    assert_eq!(submit(&update).await.unwrap().status(), STALE);
    sqlx::query("UPDATE oe_review_sessions SET expires_at=clock_timestamp()-interval '1 second'")
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(f.context(&f.token).await["valid_until"].is_null());
    let mut late = f.signal(&context, "compliant");
    late["observed_at"] = json!(Utc::now() - Duration::seconds(5));
    late["expires_at"] = json!(Utc::now() - Duration::seconds(1));
    assert_eq!(f.deliver(f.envelope(&late)).await, STALE);
    f.send(&context, "compliant").await;
    let before = f.context(&f.token).await;
    sqlx::query("DELETE FROM oe_entitlements")
        .execute(&f.pool)
        .await
        .unwrap();
    let valid: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT oe_review_evidence_until(principal_id,session_id,NULL) FROM sessions WHERE principal_id=$1"
    ).bind(before["actor"].as_str().unwrap().parse::<Uuid>().unwrap()).fetch_one(&f.pool).await.unwrap();
    assert!(valid.is_none());
    update["remove_review_proof"] = json!(true);
    assert_eq!(
        submit(&update).await.unwrap().status(),
        StatusCode::PAYMENT_REQUIRED
    );
}
