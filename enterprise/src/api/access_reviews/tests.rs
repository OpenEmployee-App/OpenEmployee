use super::*;
use crate::{
    delivery::Delivery,
    entitlement::tests::{claims, issue, signer},
    licenses::Licenses,
};
use openemployee_store::{
    Human, Store,
    local_access::{Permission, RoleUpdate},
};

mod audit;
mod campaigns;
mod group_requests;
mod receipts;
mod suspensions;

struct Fixture {
    store: Store,
    pool: PgPool,
    admin: Human,
    token: String,
    reviewer: Uuid,
    reader: String,
    employee: Human,
    subject: String,
    role: Uuid,
    page: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
    licenses: Licenses,
    term: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

// Model an already-enrolled local account. The separately tested sign-in
// ceremony is outside these transaction and authorization checks.
pub(in crate::api) async fn enroll(pool: &PgPool, who: Uuid) {
    sqlx::query(
        "INSERT INTO local_passkey_accounts(principal_id,origin,require_oidc)
        VALUES($1,'https://fixture.test',false)",
    )
    .bind(who)
    .execute(pool)
    .await
    .unwrap();
    let key: Uuid = sqlx::query_scalar(
        "INSERT INTO local_passkeys(principal_id,credential_id,credential,label)
        VALUES($1,$2,'{}','Fixture') RETURNING id",
    )
    .bind(who)
    .bind(who.as_bytes().as_slice())
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE sessions SET passkey_id=$2,last_used_at=clock_timestamp() WHERE principal_id=$1",
    )
    .bind(who)
    .bind(key)
    .execute(pool)
    .await
    .unwrap();
}

impl Fixture {
    async fn new(pool: PgPool) -> Self {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let token = store.bootstrap("Local company", "Owner").await.unwrap();
        Self::start(pool, store, token).await
    }

    async fn start(pool: PgPool, store: Store, token: String) -> Self {
        let admin = store.authenticate(&token).await.unwrap();
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let term = issue(
            &issuer,
            &claims(
                licenses.status().await.unwrap().organization_id,
                chrono::Utc::now(),
            ),
        );
        licenses.import(&term).await.unwrap();
        Delivery::install(&pool).await.unwrap();
        install(&pool).await.unwrap();
        crate::api::quarantine::install(&pool).await.unwrap();
        let worker = store.add_employee(&admin, "Grant holder").await.unwrap().id;
        let reviewer = store.add_employee(&admin, "Reviewer").await.unwrap().id;
        let subject = store.employee_session(&admin, worker).await.unwrap();
        let reader = store.employee_session(&admin, reviewer).await.unwrap();
        enroll(&pool, worker).await;
        enroll(&pool, reviewer).await;
        let employee = store.authenticate(&subject).await.unwrap();
        let role = Uuid::new_v4();
        let app = routes()
            .route("/api/v1/enterprise/audit", get(crate::api::audit))
            .merge(crate::api::retention::routes())
            .with_state(Official {
                core: store.clone(),
                licenses: licenses.clone(),
            })
            .route_layer(axum::middleware::from_fn_with_state(
                licenses.clone(),
                crate::api::identity_session_guard,
            ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let page = format!(
            "http://{}/api/v1/enterprise/access-reviews",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let f = Self {
            store,
            pool,
            admin,
            token,
            reviewer,
            reader,
            employee,
            subject,
            role,
            page,
            server,
            client,
            licenses,
            term,
        };
        f.grant(0, false).await;
        f
    }

    async fn grant(&self, revision: i64, shared: bool) {
        let mut people: std::collections::BTreeSet<_> = [self.employee.id()].into();
        if shared {
            people.insert(self.reviewer);
        }
        self.store
            .set_local_role(
                &self.admin,
                self.role,
                RoleUpdate {
                    label: "Staffing".into(),
                    expected_revision: revision,
                    enabled: true,
                    permissions: [Permission::CreateTeams].into(),
                    people,
                    groups: Default::default(),
                    expires_at: None,
                },
            )
            .await
            .unwrap();
    }
    fn scope(&self, revision: i64) -> Value {
        json!({"role_id":self.role,"subject_id":self.employee.id(),"revision":revision})
    }
    fn draft(&self, revision: i64) -> Value {
        json!({"grant":self.scope(revision),"reviewer_id":self.reviewer,"purpose":"Quarter end",
            "reference":"PRIVATE-request","review_minutes":10,"limit_minutes":90})
    }
    async fn call(
        &self,
        token: &str,
        path: &str,
        data: Option<Value>,
        expected: StatusCode,
    ) -> Value {
        let url = format!("{}{path}", self.page);
        let req = match data {
            Some(data) => self.client.post(url).json(&data),
            None => self.client.get(url),
        };
        let response = req.bearer_auth(token).send().await.unwrap();
        assert_eq!(response.status(), expected, "{path}");
        if !expected.is_success() || expected == StatusCode::NO_CONTENT {
            return Value::Null;
        }
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        response.json().await.unwrap()
    }
    async fn open(&self, revision: i64) -> String {
        self.call(
            &self.token,
            "",
            Some(self.draft(revision)),
            StatusCode::CREATED,
        )
        .await["id"]
            .as_str()
            .unwrap()
            .into()
    }
    async fn decide(&self, token: &str, id: &str, decision: &str, expected: StatusCode) {
        self.call(
            token,
            &format!("/{id}/decision"),
            Some(json!({"decision":decision,"reference":"PRIVATE-review"})),
            expected,
        )
        .await;
    }
    async fn allowed(&self) -> bool {
        match self.store.add_team(&self.employee, "Project").await {
            Ok(_) => true,
            Err(openemployee_store::Error::Denied) => false,
            other => panic!("unexpected: {other:?}"),
        }
    }
    async fn mine(&self) -> Value {
        self.call(&self.reader, "/mine", None, StatusCode::OK).await["items"].clone()
    }
    async fn lapse(&self) {
        sqlx::query("DELETE FROM oe_entitlements")
            .execute(&self.pool)
            .await
            .unwrap();
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn independent_reviewer_can_shorten_but_never_extend_a_grant(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let current = f.call(&f.token, "", None, StatusCode::OK).await;
    assert_eq!(current["grants"][0]["subject_id"], json!(f.employee.id()));
    let mut wrong = f.draft(1);
    wrong["reviewer_id"] = json!(f.employee.id());
    f.call(&f.token, "", Some(wrong), StatusCode::UNPROCESSABLE_ENTITY)
        .await;
    let id = f.open(1).await;
    f.call(&f.token, "", Some(f.draft(1)), STALE).await;
    assert_eq!(f.mine().await[0]["id"], id);
    assert_eq!(
        f.call(&f.subject, "/mine", None, StatusCode::OK).await["items"],
        json!([])
    );
    f.decide(&f.subject, &id, "keep", MISSING).await;
    f.decide(&f.token, &id, "keep", StatusCode::FORBIDDEN).await;
    f.decide(&f.reader, &id, "limit", StatusCode::NO_CONTENT)
        .await;
    f.decide(&f.reader, &id, "keep", STALE).await;
    assert!(f.allowed().await);
    let info = f.call(&f.token, "", None, StatusCode::OK).await;
    assert_eq!(info["items"][0]["status"], "limited");
    assert_eq!(
        info["grants"][0]["expires_at"],
        info["items"][0]["limit_until"]
    );
    f.call(&f.token, "", Some(f.draft(2)), STALE).await;
    f.lapse().await;
    f.call(&f.token, "", None, StatusCode::PAYMENT_REQUIRED)
        .await;
    assert!(f.allowed().await);
    sqlx::query("UPDATE local_roles SET expires_at=now() WHERE id=$1")
        .bind(f.role)
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(!f.allowed().await);
    f.licenses.import(&f.term).await.unwrap();
    assert!(!f.allowed().await);
    let audit: Vec<(Uuid, String, Value)> = sqlx::query_as(
        "SELECT actor_id,event,detail FROM history
        WHERE event IN ('access_review.opened','access_review.limited') ORDER BY seq",
    )
    .fetch_all(&f.pool)
    .await
    .unwrap();
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[0].0, f.admin.id());
    assert_eq!(audit[1].0, f.reviewer);
    assert!(!json!(audit).to_string().contains("PRIVATE-"));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn changes_to_people_scope_and_deadline_invalidate_pending_decisions(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let editor = f
        .store
        .add_employee(&f.admin, "Temporary editor")
        .await
        .unwrap()
        .id;
    let proxy = f.store.employee_session(&f.admin, editor).await.unwrap();
    f.call(&proxy, "/mine", None, StatusCode::FORBIDDEN).await;
    let mut invalid = f.draft(1);
    invalid["reviewer_id"] = json!(editor);
    f.call(&f.token, "", Some(invalid), STALE).await;
    let first = f.open(1).await;
    f.grant(1, true).await;
    f.decide(&f.reader, &first, "suspend", STALE).await;
    f.call(&f.token, "", Some(f.draft(2)), STALE).await;
    assert!(f.allowed().await);
    f.grant(2, false).await;
    let second = f.open(3).await;
    sqlx::query("UPDATE local_passkey_accounts SET revision=revision+1 WHERE principal_id=$1")
        .bind(f.reviewer)
        .execute(&f.pool)
        .await
        .unwrap();
    f.decide(&f.reader, &second, "keep", STALE).await;
    assert_eq!(f.mine().await, json!([]));
    let current = f.open(3).await;
    sqlx::query("UPDATE oe_access_reviews SET deadline=clock_timestamp() WHERE id=$1")
        .bind(Uuid::parse_str(&current).unwrap())
        .execute(&f.pool)
        .await
        .unwrap();
    f.decide(&f.reader, &current, "keep", STALE).await;
    let final_id = f.open(3).await;
    f.call(
        &f.token,
        &format!("/{final_id}/withdraw"),
        Some(json!({"reference":"CASE-4"})),
        StatusCode::NO_CONTENT,
    )
    .await;
    f.decide(&f.reader, &final_id, "suspend", STALE).await;
    assert!(f.allowed().await);
    let page = f.call(&f.token, "", None, StatusCode::OK).await;
    let states: Vec<_> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["status"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["withdrawn", "expired", "stale", "stale"]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_new_term_or_new_holder_cannot_reuse_a_prior_request(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let id = f.open(1).await;
    let mut next = f.licenses.require().await.unwrap();
    next.revision += 1;
    let (issuer, _) = signer();
    f.licenses.import(&issue(&issuer, &next)).await.unwrap();
    f.decide(&f.reader, &id, "suspend", STALE).await;
    assert_eq!(f.mine().await, json!([]));
    let refreshed = f.open(1).await;
    sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
        .bind(f.employee.id())
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE principals SET enabled=true WHERE id=$1")
        .bind(f.employee.id())
        .execute(&f.pool)
        .await
        .unwrap();
    f.grant(2, false).await;
    f.decide(&f.reader, &refreshed, "keep", STALE).await;
    assert_eq!(f.mine().await, json!([]));
    let fresh = f.open(3).await;
    f.decide(&f.reader, &fresh, "keep", StatusCode::NO_CONTENT)
        .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn concurrent_decisions_restore_and_emergency_suspension_do_not_reactivate_roles(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    let id = f.open(1).await;
    let url = format!("{}/{id}/decision", f.page);
    let keep = || {
        f.client
            .post(&url)
            .bearer_auth(&f.reader)
            .json(&json!({"decision":"keep","reference":"Q1"}))
            .send()
    };
    let (a, b) = tokio::join!(keep(), keep());
    let mut codes = [a.unwrap().status().as_u16(), b.unwrap().status().as_u16()];
    codes.sort();
    assert_eq!(codes, [204, 409]);
    assert!(f.allowed().await);
    let stale = f.open(1).await;
    sqlx::query(
        "UPDATE oe_audit_retention SET review_required=true,stream_epoch=gen_random_uuid()",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    f.decide(&f.reader, &stale, "suspend", STALE).await;
    sqlx::query("UPDATE oe_audit_retention SET review_required=false")
        .execute(&f.pool)
        .await
        .unwrap();
    f.decide(&f.reader, &stale, "suspend", STALE).await;
    let active = f.open(1).await;
    let stop = json!({"grant":f.scope(1),"reference":"Incident-5"});
    f.call(
        &f.reader,
        "/suspend",
        Some(stop.clone()),
        StatusCode::FORBIDDEN,
    )
    .await;
    f.call(
        &f.token,
        "/suspend",
        Some(stop.clone()),
        StatusCode::NO_CONTENT,
    )
    .await;
    f.call(&f.token, "/suspend", Some(stop), STALE).await;
    f.decide(&f.reader, &active, "keep", STALE).await;
    assert!(!f.allowed().await);
    f.grant(2, false).await;
    assert!(f.allowed().await);
    f.decide(&f.reader, &active, "suspend", STALE).await;
    let next = f.open(3).await;
    f.decide(&f.reader, &next, "suspend", StatusCode::NO_CONTENT)
        .await;
    f.lapse().await;
    assert!(!f.allowed().await);
    f.licenses.import(&f.term).await.unwrap();
    assert!(!f.allowed().await);
}
