//! Core permission routes through commercial projection, export and local TLS delivery.
use super::*;
use crate::{
    delivery::{Delivery, tests::check_access_receipts},
    entitlement::tests::{claims, issue, signer},
};
use reqwest::Method;
use serde_json::{Value, json};
use sqlx::PgPool;

struct Fixture {
    pool: PgPool,
    base: String,
    owner_id: Uuid,
    admin_id: Uuid,
    owner: String,
    admin: String,
    target: Uuid,
    collection: Uuid,
    before: i64,
    http: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn pause_projection(&self) -> sqlx::Transaction<'static, sqlx::Postgres> {
        let mut gate = self.pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE oe_audit_evidence IN SHARE MODE")
            .execute(&mut *gate)
            .await
            .unwrap();
        gate
    }

    async fn waiting(&self) {
        tokio::time::timeout(std::time::Duration::from_secs(8), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
                  AND relation='oe_audit_evidence'::regclass
                  AND database=(SELECT oid FROM pg_database WHERE datname=current_database()))",
            )
            .fetch_one(&self.pool)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the operation must reach the blocked audit projection");
    }

    async fn resume_after(
        &self,
        mut gate: sqlx::Transaction<'static, sqlx::Postgres>,
        deadline: DateTime<Utc>,
    ) {
        self.waiting().await;
        sqlx::query(
            "SELECT pg_sleep(greatest(0,extract(epoch FROM $1::timestamptz-clock_timestamp())))",
        )
        .bind(deadline)
        .execute(&mut *gate)
        .await
        .unwrap();
        gate.commit().await.unwrap();
    }
    async fn new(pool: PgPool) -> Self {
        let core = Store::from_pool(pool.clone()).await.unwrap();
        let admin = core
            .bootstrap("PRIVATE company", "PRIVATE administrator")
            .await
            .unwrap();
        let actor = core.authenticate(&admin).await.unwrap();
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        licenses
            .import(&issue(&issuer, &claims(org, Utc::now())))
            .await
            .unwrap();
        Delivery::install(&pool).await.unwrap();
        let owner_id = core
            .add_employee(&actor, "PRIVATE curator")
            .await
            .unwrap()
            .id;
        let owner = core.employee_session(&actor, owner_id).await.unwrap();
        let target = core.add_employee(&actor, "PRIVATE clerk").await.unwrap().id;
        let team = core.add_team(&actor, "PRIVATE team").await.unwrap().id;
        for member in [owner_id, target] {
            core.add_membership(&actor, member, team, "member")
                .await
                .unwrap();
        }
        let curator = core.authenticate(&owner).await.unwrap();
        let collection = core
            .create_collection(&curator, Uuid::new_v4(), "PRIVATE procedures")
            .await
            .unwrap();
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
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        Self {
            pool,
            base,
            owner_id,
            admin_id: actor.id(),
            owner,
            admin,
            target,
            collection,
            before,
            http,
            server,
        }
    }

    fn grant(&self, expires: Option<DateTime<Utc>>) -> Value {
        json!({"principal_id":self.target,"can_publish":false,"can_delegate":false,"expires_at":expires})
    }

    async fn call(
        &self,
        token: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
        status: StatusCode,
    ) -> Value {
        let request = self
            .http
            .request(
                method,
                format!("{}/knowledge/collections/{path}", self.base),
            )
            .bearer_auth(token);
        let request = if let Some(value) = body {
            request.json(&value)
        } else {
            request
        };
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), status);
        assert!(
            response.headers()[header::CACHE_CONTROL]
                .to_str()
                .unwrap()
                .contains("no-store")
        );
        response.json().await.unwrap()
    }

    fn member(&self, generation: i64) -> String {
        format!(
            "{}/members/{}?revision={generation}",
            self.collection, self.target
        )
    }

    async fn events(&self) -> Vec<(Uuid, String, Value)> {
        sqlx::query_as("SELECT actor_id,event,detail FROM history WHERE seq>$1 ORDER BY seq")
            .bind(self.before)
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    async fn verify(&self, expected: &[(Uuid, &str)], retry: &str) {
        let local = self.events().await;
        assert_eq!(local.len(), expected.len());
        for ((actor, event, detail), wanted) in local.iter().zip(expected) {
            assert_eq!((*actor, event.as_str()), *wanted);
            let allowed = match event.as_str() {
                "knowledge.access_granted"
                | "knowledge.access_revoked"
                | "knowledge.expired_access_removed"
                | "knowledge.access_already_absent" => {
                    json!({"collection":self.collection,"principal":self.target})
                }
                "knowledge.members_inspected" | "knowledge.directory_inspected" => {
                    json!({"collection":self.collection})
                }
                _ => json!({}),
            };
            assert_eq!(detail, &allowed);
        }
        let page: Vec<Value> = self
            .http
            .get(format!("{}/enterprise/audit", self.base))
            .bearer_auth(&self.admin)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let exported: Vec<_> = page
            .iter()
            .rev()
            .filter(|v| v["seq"].as_i64().unwrap() > self.before)
            .collect();
        assert_eq!(exported.len(), expected.len());
        for (record, (actor, event)) in exported.iter().zip(expected) {
            assert_eq!(record["actor_id"], json!(actor));
            assert_eq!(record["event"], *event);
            assert_eq!(record["class"], "company");
            assert!(record["task_id"].is_null());
            assert_eq!(record.as_object().unwrap().len(), 9);
            assert!(record.get("detail").is_none());
            for marker in [
                "PRIVATE",
                &self.target.to_string(),
                &self.collection.to_string(),
            ] {
                assert!(!record.to_string().contains(marker));
            }
        }
        let mut delivered = expected.to_vec();
        delivered.push((self.admin_id, "admin.audit_exported"));
        check_access_receipts(&self.pool, self.before, &delivered, retry).await;
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expiry_in_projection_restores_the_existing_reader_and_sends_only_the_refusal(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    f.call(
        &f.owner,
        Method::PUT,
        &f.member(1),
        Some(f.grant(None)),
        StatusCode::OK,
    )
    .await;
    let membership = || {
        sqlx::query_as::<_, (i64, Uuid, bool, Option<DateTime<Utc>>)>(
            "SELECT c.generation,m.binding,m.can_publish,m.expires_at FROM knowledge_members m
            JOIN knowledge_collections c ON c.id=m.collection_id
            WHERE c.id=$1 AND m.principal_id=$2",
        )
        .bind(f.collection)
        .bind(f.target)
        .fetch_one(&f.pool)
    };
    let old = membership().await.unwrap();
    let gate = f.pause_projection().await;
    let deadline: DateTime<Utc> =
        sqlx::query_scalar("SELECT clock_timestamp()+interval '3 seconds'")
            .fetch_one(&f.pool)
            .await
            .unwrap();
    let mut replacement = f.grant(Some(deadline));
    replacement["can_publish"] = json!(true);
    let path = f.member(2);
    tokio::join!(
        f.call(
            &f.owner,
            Method::PUT,
            &path,
            Some(replacement),
            StatusCode::UNPROCESSABLE_ENTITY
        ),
        f.resume_after(gate, deadline)
    );
    assert_eq!(membership().await.unwrap(), old);
    f.call(&f.owner, Method::DELETE, &path, None, StatusCode::OK)
        .await;
    f.verify(
        &[
            (f.owner_id, "knowledge.access_granted"),
            (f.owner_id, "knowledge.access_grant_expired"),
            (f.owner_id, "knowledge.access_revoked"),
        ],
        "knowledge.access_grant_expired",
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_session_ending_during_projection_cannot_expose_the_roster(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let gate = f.pause_projection().await;
    let deadline: DateTime<Utc> = sqlx::query_scalar(
        "UPDATE sessions SET expires_at=clock_timestamp()+interval '3 seconds'
            WHERE principal_id=$1 RETURNING expires_at",
    )
    .bind(f.owner_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    let path = format!("{}/members", f.collection);
    let (response, ()) = tokio::join!(
        f.call(&f.owner, Method::GET, &path, None, StatusCode::FORBIDDEN),
        f.resume_after(gate, deadline)
    );
    assert_eq!(response["error"]["code"], "forbidden");
    assert!(f.events().await.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn journal_failure_cannot_remove_an_existing_grant_or_release_member_details(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.call(
        &f.owner,
        Method::PUT,
        &f.member(1),
        Some(f.grant(None)),
        StatusCode::OK,
    )
    .await;
    let before = f.events().await;
    sqlx::raw_sql(
        "CREATE FUNCTION reject_permission_event() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'PRIVATE fixture failure'; END $$;
         CREATE TRIGGER hold_access BEFORE INSERT ON oe_audit_evidence
         FOR EACH ROW EXECUTE FUNCTION reject_permission_event()",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    let unavailable = StatusCode::SERVICE_UNAVAILABLE;
    let body = f
        .call(&f.owner, Method::DELETE, &f.member(2), None, unavailable)
        .await;
    assert_eq!(body["error"]["code"], "storage_unavailable");
    assert!(!body.to_string().contains("PRIVATE"));
    let path = format!("{}/members", f.collection);
    for actor in [&f.owner, &f.admin] {
        assert_eq!(
            f.call(actor, Method::GET, &path, None, unavailable).await,
            body
        );
    }
    assert_eq!(f.events().await, before);
    sqlx::query("DROP TRIGGER hold_access ON oe_audit_evidence")
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(
        f.call(&f.owner, Method::GET, &path, None, StatusCode::OK)
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        f.call(&f.owner, Method::DELETE, &f.member(2), None, StatusCode::OK)
            .await["generation"],
        3
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_lost_directory_selection_during_projection_never_creates_a_binding(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let path = format!("{}/directory", f.collection);
    let found = f
        .call(
            &f.owner,
            Method::POST,
            &path,
            Some(json!({"query":"PRIVATE clerk"})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(found["items"][0]["principal_id"], json!(f.target));
    let request =
        json!({"generation":1,"selection":found["items"][0]["selection"],"grant":f.grant(None)});
    let mut gate = f.pause_projection().await;
    tokio::join!(
        f.call(
            &f.owner,
            Method::PUT,
            &path,
            Some(request),
            StatusCode::CONFLICT
        ),
        async {
            f.waiting().await;
            let change = sqlx::query("DELETE FROM memberships WHERE principal_id=$1")
                .bind(f.target)
                .execute(&mut *gate)
                .await
                .unwrap();
            assert_eq!(change.rows_affected(), 1);
            gate.commit().await.unwrap();
        }
    );
    let (generation,member):(i64,bool) = sqlx::query_as(
        "SELECT generation, EXISTS(SELECT FROM knowledge_members WHERE collection_id=c.id AND principal_id=$2)
         FROM knowledge_collections c WHERE id=$1"
    ).bind(f.collection).bind(f.target).fetch_one(&f.pool).await.unwrap();
    assert_eq!((generation, member), (1, false));
    f.verify(
        &[
            (f.owner_id, "knowledge.directory_inspected"),
            (f.owner_id, "knowledge.access_grant_stale"),
        ],
        "knowledge.access_grant_stale",
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn owner_decisions_remain_distinct_and_private_through_receiver_retry(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let members = format!("{}/members", f.collection);
    let directory = format!("{}/directory", f.collection);
    let ok = StatusCode::OK;
    let denied = StatusCode::FORBIDDEN;
    let stale = StatusCode::CONFLICT;
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    f.call(
        "unrecognized",
        Method::GET,
        &members,
        None,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    let hidden = f.call(&f.admin, Method::GET, &members, None, denied).await;
    let missing = f
        .call(
            &f.admin,
            Method::GET,
            &format!("{}/members", Uuid::new_v4()),
            None,
            denied,
        )
        .await;
    assert_eq!(hidden, missing);
    let search = json!({"query":"PRIVATE clerk"});
    f.call(
        &f.admin,
        Method::POST,
        &directory,
        Some(search.clone()),
        denied,
    )
    .await;
    f.call(
        &f.admin,
        Method::PUT,
        &f.member(1),
        Some(f.grant(None)),
        denied,
    )
    .await;
    f.call(&f.admin, Method::DELETE, &f.member(1), None, denied)
        .await;
    assert_eq!(
        f.call(&f.owner, Method::GET, &members, None, ok)
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let found = f
        .call(&f.owner, Method::POST, &directory, Some(search), ok)
        .await;
    assert_eq!(found["items"][0]["principal_id"], json!(f.target));
    let mut request =
        json!({"generation":1,"selection":found["items"][0]["selection"],"grant":f.grant(None)});
    let old = request["selection"].take();
    request["selection"] = json!("PRIVATE stale selection");
    f.call(
        &f.owner,
        Method::PUT,
        &directory,
        Some(request.clone()),
        stale,
    )
    .await;
    request["selection"] = old;
    assert_eq!(
        f.call(&f.owner, Method::PUT, &directory, Some(request), ok)
            .await["generation"],
        2
    );
    f.call(
        &f.owner,
        Method::PUT,
        &f.member(1),
        Some(f.grant(None)),
        stale,
    )
    .await;
    f.call(&f.owner, Method::DELETE, &f.member(1), None, stale)
        .await;
    let expired = f.grant(Some(Utc::now() - chrono::Duration::hours(1)));
    f.call(&f.owner, Method::PUT, &f.member(2), Some(expired), invalid)
        .await;
    assert_eq!(
        f.call(&f.owner, Method::DELETE, &f.member(2), None, ok)
            .await["generation"],
        3
    );
    assert_eq!(
        f.call(&f.owner, Method::DELETE, &f.member(3), None, ok)
            .await["generation"],
        4
    );
    let timed = f.grant(Some(Utc::now() + chrono::Duration::hours(1)));
    assert_eq!(
        f.call(&f.owner, Method::PUT, &f.member(4), Some(timed), ok)
            .await["generation"],
        5
    );
    // Move only the disposable grant's deadline; no background expiry event.
    sqlx::query(
        "UPDATE knowledge_members SET expires_at=clock_timestamp()-interval '1 second'
        WHERE collection_id=$1 AND principal_id=$2",
    )
    .bind(f.collection)
    .bind(f.target)
    .execute(&f.pool)
    .await
    .unwrap();
    assert_eq!(
        f.call(&f.owner, Method::DELETE, &f.member(5), None, ok)
            .await["generation"],
        6
    );
    let owner = f.owner_id;
    let admin = f.admin_id;
    f.verify(
        &[
            (admin, "knowledge.members_inspection_denied"),
            (admin, "knowledge.members_inspection_denied"),
            (admin, "knowledge.directory_inspection_denied"),
            (admin, "knowledge.access_grant_denied"),
            (admin, "knowledge.access_revoke_denied"),
            (owner, "knowledge.members_inspected"),
            (owner, "knowledge.directory_inspected"),
            (owner, "knowledge.access_grant_stale"),
            (owner, "knowledge.access_granted"),
            (owner, "knowledge.access_grant_stale"),
            (owner, "knowledge.access_revoke_stale"),
            (owner, "knowledge.access_grant_expired"),
            (owner, "knowledge.access_revoked"),
            (owner, "knowledge.access_already_absent"),
            (owner, "knowledge.access_granted"),
            (owner, "knowledge.expired_access_removed"),
        ],
        "knowledge.access_grant_denied",
    )
    .await;
}
