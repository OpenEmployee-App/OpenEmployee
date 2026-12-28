use super::*;
use crate::{
    api::access_reviews::tests::enroll,
    delivery::Delivery,
    entitlement::tests::{claims, issue, signer},
    licenses::Licenses,
};
use openemployee_store::{Human, SeatBudget, UpdateSources};

mod audit;
mod chat;
mod files;
mod mail;
mod release;

struct Fixture {
    pool: PgPool,
    core: Store,
    admin: Human,
    token: String,
    employee: Human,
    author: String,
    other: String,
    seat: Uuid,
    url: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort()
    }
}

fn rule(literal: &str) -> SourceRule {
    SourceRule {
        id: "private-rule".into(),
        source: "human.request".into(),
        literal: literal.into(),
        mode: DetectionMode::Block,
    }
}

fn redact_part(source: &str, literal: &str) -> SourceRule {
    SourceRule {
        id: "partial".into(),
        source: source.into(),
        mode: DetectionMode::Redact,
        ..rule(literal)
    }
}

impl Fixture {
    async fn pause_read(&self) -> sqlx::Transaction<'_, sqlx::Postgres> {
        sqlx::raw_sql(
            "CREATE OR REPLACE FUNCTION pause_masked_read() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN PERFORM pg_advisory_xact_lock(78542); RETURN NEW; END $$;
             CREATE OR REPLACE TRIGGER pause_masked_read BEFORE INSERT ON oe_audit_evidence
             FOR EACH ROW WHEN (NEW.event IN ('quarantine.mail_read','quarantine.file_read',
               'quarantine.mask_previewed','quarantine.mask_accepted'))
             EXECUTE FUNCTION pause_masked_read()",
        )
        .execute(&self.pool)
        .await
        .unwrap();
        let mut hold = self.pool.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock(78542)")
            .execute(&mut *hold)
            .await
            .unwrap();
        hold
    }
    async fn waiting(&self) {
        tokio::time::timeout(std::time::Duration::from_secs(15),async {
            while !sqlx::query_scalar::<_,bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE database=(SELECT oid FROM pg_database WHERE datname=current_database())
                  AND locktype='advisory' AND objid=78542 AND NOT granted)"
            ).fetch_one(&self.pool).await.unwrap(){
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }).await.unwrap();
    }
    async fn new(pool: PgPool) -> Self {
        Self::with_tools(pool, &[]).await
    }

    async fn with_tools(pool: PgPool, capabilities: &[&str]) -> Self {
        Self::configured(pool, capabilities, None).await
    }
    async fn configured(
        pool: PgPool,
        capabilities: &[&str],
        files: Option<openemployee::DocumentReader>,
    ) -> Self {
        let core = Store::from_pool(pool.clone()).await.unwrap();
        let token = core.bootstrap("Company", "Control").await.unwrap();
        let admin = core.authenticate(&token).await.unwrap();
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        licenses
            .import(&issue(&issuer, &claims(org, chrono::Utc::now())))
            .await
            .unwrap();
        Delivery::install(&pool).await.unwrap();
        install(&pool).await.unwrap();
        let team = core.add_team(&admin, "Operations").await.unwrap().id;
        let person = async |name: &str| {
            let id = core.add_employee(&admin, name).await.unwrap().id;
            let credential = core.employee_session(&admin, id).await.unwrap();
            enroll(&pool, id).await;
            credential
        };
        let author = person("Requester").await;
        let other = person("Elsewhere").await;
        let employee = core.authenticate(&author).await.unwrap();
        let profile = core
            .register_model(
                &admin,
                serde_json::from_value(json!({
                    "profile":{"label":"Local","model":"unused","endpoint":"http://127.0.0.1:1",
                        "max_call_micros":0,"data":{"scope":"all_authorized"}}
                }))
                .unwrap(),
                None,
            )
            .await
            .unwrap()
            .id;
        let digest=core.publish_role(&admin,serde_json::from_value(json!({
            "schema_version":1,"role":"review","title":"Reviewer","mission":"Confirm a date.",
            "duties":[{"id":"confirm","description":"Check the date.","evidence":["Current source"]}],
            "capabilities":capabilities
        })).unwrap()).await.unwrap();
        let seat = core
            .deploy(
                &admin,
                serde_json::from_value(json!({
                    "team_id":team,"name":"Coordinator","role":"review","digest":digest,
                    "mode":"supervised","primary":profile
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        core.set_requester(&admin, seat, employee.id(), true)
            .await
            .unwrap();
        core.set_source_rules(
            &admin,
            seat,
            UpdateSources {
                expected_revision: 0,
                rules: vec![rule("PRIVATE-NUMBER")],
            },
        )
        .await
        .unwrap();
        core.company_budget(&admin, 0).await.unwrap();
        core.seat_budget(
            &admin,
            seat,
            SeatBudget {
                daily_ceiling: 0,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
        let mut app = routes()
            .with_state(Official {
                core: core.clone(),
                licenses: licenses.clone(),
            })
            .merge(crate::controls::routes(core.clone(), licenses));
        if let Some(files) = files {
            app = app.layer(axum::Extension(files));
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/api/v1/enterprise",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        Self {
            pool,
            core,
            admin,
            token,
            employee,
            author,
            other,
            seat,
            url,
            client,
            server,
        }
    }

    async fn call(
        &self,
        token: &str,
        path: &str,
        data: Option<Value>,
        expected: StatusCode,
    ) -> Value {
        let url = format!("{}/{}", self.url, path);
        let request = match data {
            Some(json) => self.client.post(url).json(&json),
            None => self.client.get(url),
        };
        let response = request.bearer_auth(token).send().await.unwrap();
        assert_eq!(response.status(), expected, "{path}");
        if expected == StatusCode::NO_CONTENT || !expected.is_success() {
            if path.starts_with("quarantine/") && path.ends_with("/read") {
                assert!(response.bytes().await.unwrap().is_empty());
            }
            return Value::Null;
        }
        if path.starts_with("quarantine") {
            assert_eq!(response.headers()["cache-control"], "no-store");
        }
        let body = response.text().await.unwrap();
        assert!(!body.contains("PRIVATE-NUMBER") && !body.contains("PRIVATE-TITLE"));
        if token == self.token {
            assert!(!body.contains("Check reference") && !body.contains("private-rule"));
        }
        serde_json::from_str(&body).unwrap()
    }

    async fn blocked(&self, key: &str) -> (Uuid, String) {
        let task = self
            .core
            .submit(
                &self.employee,
                self.seat,
                "PRIVATE-TITLE",
                json!({"request":"Check reference PRIVATE-NUMBER with finance."}),
                key,
            )
            .await
            .unwrap();
        let lease = self.core.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), task.id);
        assert!(matches!(
            self.core.plan_live(&lease).await,
            Err(Error::Conflict("required content was blocked"))
        ));
        self.core.hold(&lease, "blocked").await.unwrap();
        let page = self
            .call(&self.token, "quarantine", None, StatusCode::OK)
            .await;
        let row = &page["items"][0];
        assert_eq!(row["status"], "pending", "{page}");
        (task.id, row["id"].as_str().unwrap().to_owned())
    }
    async fn offer(&self, id: &str) {
        self.call(
            &self.token,
            &format!("quarantine/{id}/decision"),
            Some(json!({"action":"offer_mask","minutes":5})),
            StatusCode::NO_CONTENT,
        )
        .await;
    }
    async fn preview(&self, id: &str) -> Value {
        let row = self
            .call(
                &self.author,
                &format!("quarantine/{id}/preview"),
                Some(json!({})),
                StatusCode::OK,
            )
            .await;
        assert_eq!(row["request"], "Check reference [redacted] with finance.");
        json!({"digest":row["digest"],"task_revision":row["task_revision"]})
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn overlapping_request_rules_mask_the_union_before_preview(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.core
        .set_source_rules(
            &f.admin,
            f.seat,
            UpdateSources {
                expected_revision: 1,
                rules: vec![
                    rule("PRIVATE-NUMBER"),
                    redact_part("human.request", "NUMBER with"),
                ],
            },
        )
        .await
        .unwrap();
    let (task, id) = f.blocked("overlapping-direct").await;
    f.offer(&id).await;
    let preview = f
        .call(
            &f.author,
            &format!("quarantine/{id}/preview"),
            Some(json!({})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(preview["request"], "Check reference [redacted] finance.");
    assert_eq!(
        f.core.detail(&f.admin, task).await.unwrap().task.state,
        "waiting"
    );
    assert!(f.core.claim_live().await.unwrap().is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn only_the_requester_can_accept_the_exact_masked_revision_once(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let (task, id) = f.blocked("direct").await;
    let action = format!("quarantine/{id}");
    f.call(&f.author, "quarantine", None, StatusCode::FORBIDDEN)
        .await;
    f.call(
        &f.author,
        &format!("{action}/decision"),
        Some(json!({"action":"offer_mask","minutes":2})),
        StatusCode::FORBIDDEN,
    )
    .await;
    f.call(
        &f.token,
        &format!("{action}/decision"),
        Some(json!({"action":"offer_mask","minutes":31})),
        INVALID,
    )
    .await;
    f.offer(&id).await;
    let page = f
        .call(&f.author, "quarantine/mine", None, StatusCode::OK)
        .await;
    assert_eq!(page["items"][0]["status"], "offered");
    assert_eq!(
        f.call(&f.other, "quarantine/mine", None, StatusCode::OK)
            .await["items"],
        json!([])
    );
    f.call(
        &f.other,
        &format!("{action}/preview"),
        Some(json!({})),
        MISSING,
    )
    .await;
    f.call(
        &f.token,
        &format!("{action}/preview"),
        Some(json!({})),
        StatusCode::FORBIDDEN,
    )
    .await;
    let authorization = f.preview(&id).await;
    let mut altered = authorization.clone();
    altered["digest"] = json!("other");
    f.call(&f.author, &format!("{action}/accept"), Some(altered), STALE)
        .await;
    f.call(
        &f.other,
        &format!("{action}/accept"),
        Some(authorization.clone()),
        MISSING,
    )
    .await;
    f.call(
        &f.author,
        &format!("{action}/accept"),
        Some(authorization.clone()),
        StatusCode::NO_CONTENT,
    )
    .await;
    f.call(
        &f.author,
        &format!("{action}/accept"),
        Some(authorization),
        STALE,
    )
    .await;
    let lease = f.core.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), task);
    let plan = f.core.plan_live(&lease).await.unwrap();
    assert_eq!(
        plan.input,
        json!({"request":"Check reference [redacted] with finance."})
    );
    assert!(plan.tools.is_empty());
    let page = f
        .call(&f.token, "quarantine?history=true", None, StatusCode::OK)
        .await;
    assert_eq!(page["items"][0]["status"], "released");
    let retained:Vec<(String,Uuid)>=sqlx::query_as(
        "SELECT event,actor_id FROM oe_audit_evidence WHERE task_id=$1 AND event LIKE 'quarantine.%' ORDER BY seq")
        .bind(task).fetch_all(&f.pool).await.unwrap();
    assert_eq!(
        retained,
        [
            ("quarantine.mask_offered".to_owned(), f.admin.id()),
            ("quarantine.mask_previewed".to_owned(), f.employee.id()),
            ("quarantine.mask_accepted".to_owned(), f.employee.id())
        ]
    );
    let queue: Value =
        sqlx::query_scalar("SELECT to_jsonb(q) FROM oe_content_cases q WHERE task_id=$1")
            .bind(task)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert!(!queue.to_string().contains("PRIVATE") && !queue.to_string().contains("finance"));
    f.core.hold(&lease, "review").await.unwrap();
    f.blocked("different").await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_lapse_or_restored_snapshot_cannot_resurrect_a_review(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let (task, id) = f.blocked("lapse").await;
    f.offer(&id).await;
    let proof = f.preview(&id).await;
    let accept = format!("quarantine/{id}/accept");
    sqlx::query(
        "UPDATE oe_audit_retention SET stream_epoch=gen_random_uuid(),review_required=true",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    f.call(&f.author, &accept, Some(proof.clone()), STALE).await;
    sqlx::query("UPDATE oe_audit_retention SET review_required=false")
        .execute(&f.pool)
        .await
        .unwrap();
    f.call(&f.author, &accept, Some(proof), STALE).await;
    let (_, id) = f.blocked("next").await;
    f.offer(&id).await;
    let proof = f.preview(&id).await;
    sqlx::query("DELETE FROM oe_entitlements")
        .execute(&f.pool)
        .await
        .unwrap();
    f.call(
        &f.author,
        &format!("quarantine/{id}/accept"),
        Some(proof),
        StatusCode::PAYMENT_REQUIRED,
    )
    .await;
    f.call(&f.token, "quarantine", None, StatusCode::PAYMENT_REQUIRED)
        .await;
    let detail = f.core.detail(&f.employee, task).await.unwrap();
    assert_eq!(detail.task.revision, 1);
    f.core
        .retry_held(&f.admin, task, detail.task.revision)
        .await
        .unwrap();
    let lease = f.core.claim_live().await.unwrap().unwrap();
    assert!(matches!(
        f.core.plan_live(&lease).await,
        Err(Error::Conflict("required content was blocked"))
    ));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reviewers_can_deny_or_withdraw_and_the_deadline_cannot_be_extended(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let (_, id) = f.blocked("deny").await;
    f.call(
        &f.token,
        &format!("quarantine/{id}/decision"),
        Some(json!({"action":"keep_blocked"})),
        StatusCode::NO_CONTENT,
    )
    .await;
    f.call(
        &f.token,
        &format!("quarantine/{id}/decision"),
        Some(json!({"action":"offer_mask","minutes":3})),
        STALE,
    )
    .await;
    let (_, id) = f.blocked("withdraw").await;
    f.offer(&id).await;
    let proof = f.preview(&id).await;
    f.call(
        &f.token,
        &format!("quarantine/{id}/withdraw"),
        Some(json!({})),
        StatusCode::NO_CONTENT,
    )
    .await;
    f.call(
        &f.author,
        &format!("quarantine/{id}/accept"),
        Some(proof),
        STALE,
    )
    .await;
    let (_, id) = f.blocked("expired").await;
    f.offer(&id).await;
    let proof = f.preview(&id).await;
    sqlx::query("UPDATE oe_content_cases SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(id.parse::<Uuid>().unwrap())
        .execute(&f.pool)
        .await
        .unwrap();
    f.call(
        &f.author,
        &format!("quarantine/{id}/accept"),
        Some(proof),
        STALE,
    )
    .await;
    f.call(
        &f.author,
        &format!("quarantine/{id}/preview"),
        Some(json!({})),
        STALE,
    )
    .await;
    assert_eq!(
        f.call(&f.author, "quarantine/mine", None, StatusCode::OK)
            .await["items"],
        json!([])
    );
    let history = f
        .call(&f.token, "quarantine?history=true", None, StatusCode::OK)
        .await;
    let states: Vec<_> = history["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["status"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["expired", "withdrawn", "kept"]);
    let events:Vec<String>=sqlx::query_scalar(
        "SELECT event FROM oe_audit_evidence WHERE event IN ('quarantine.kept_blocked','quarantine.mask_withdrawn','quarantine.mask_accepted') ORDER BY seq")
        .fetch_all(&f.pool).await.unwrap();
    assert_eq!(
        events,
        ["quarantine.kept_blocked", "quarantine.mask_withdrawn"]
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn current_company_policy_and_requester_rights_win_over_an_offer(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let (_, id) = f.blocked("withdrawn-authority").await;
    f.offer(&id).await;
    let proof = f.preview(&id).await;
    f.core
        .set_requester(&f.admin, f.seat, f.employee.id(), false)
        .await
        .unwrap();
    f.call(
        &f.author,
        &format!("quarantine/{id}/accept"),
        Some(proof.clone()),
        STALE,
    )
    .await;
    f.core
        .set_requester(&f.admin, f.seat, f.employee.id(), true)
        .await
        .unwrap();
    f.call(
        &f.author,
        &format!("quarantine/{id}/accept"),
        Some(proof),
        STALE,
    )
    .await;
    assert_eq!(
        f.call(&f.author, "quarantine/mine", None, StatusCode::OK)
            .await["items"],
        json!([])
    );
    let (_, id) = f.blocked("new-policy").await;
    f.offer(&id).await;
    let proof = f.preview(&id).await;
    let (_, pending) = f.blocked("not-yet-reviewed").await;
    let publish = |revision, deny: bool| {
        json!({"expected_revision":revision,"rules":{
        "deny_model_sources":if deny {vec!["human.request"]} else {vec![]}}})
    };
    f.call(&f.token, "policy", Some(publish(0, true)), StatusCode::OK)
        .await;
    for (token, path) in [(&f.token, "quarantine"), (&f.author, "quarantine/mine")] {
        let page = f.call(token, path, None, StatusCode::OK).await;
        assert_eq!(page["items"], json!([]), "{path}");
    }
    let history = f
        .call(&f.token, "quarantine?history=true", None, StatusCode::OK)
        .await;
    for prior in [&id, &pending] {
        assert!(history["items"].as_array().unwrap().iter().any(|item| {
            item["id"].as_str() == Some(prior.as_str()) && item["status"] == "stale"
        }));
    }
    f.call(
        &f.author,
        &format!("quarantine/{id}/preview"),
        Some(json!({})),
        STALE,
    )
    .await;
    f.call(&f.token, "policy", Some(publish(1, false)), StatusCode::OK)
        .await;
    f.call(
        &f.author,
        &format!("quarantine/{id}/accept"),
        Some(proof),
        STALE,
    )
    .await;
    let policy = f
        .call(&f.token, "policy/history", None, StatusCode::OK)
        .await;
    assert_eq!(policy["items"][0]["revision"], 2);
    assert_eq!(
        policy["items"][1]["rules"]["deny_model_sources"],
        json!(["human.request"])
    );
    let (_, id) = f.blocked("seat-rules").await;
    f.offer(&id).await;
    let proof = f.preview(&id).await;
    f.core
        .set_source_rules(
            &f.admin,
            f.seat,
            UpdateSources {
                expected_revision: 1,
                rules: vec![
                    rule("PRIVATE-NUMBER"),
                    SourceRule {
                        id: "mask".into(),
                        ..rule("[redacted]")
                    },
                ],
            },
        )
        .await
        .unwrap();
    f.call(
        &f.author,
        &format!("quarantine/{id}/accept"),
        Some(proof),
        STALE,
    )
    .await;
    let (_, id) = f.blocked("blocked-mask").await;
    f.call(
        &f.token,
        &format!("quarantine/{id}/decision"),
        Some(json!({"action":"offer_mask","minutes":3})),
        STALE,
    )
    .await;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM model_reservations")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expiry_at_the_last_audit_write_rolls_back_the_request_and_decision(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let (_, first) = f.blocked("first").await;
    f.offer(&first).await;
    let wrong = f.preview(&first).await;
    let (task, second) = f.blocked("second").await;
    f.offer(&second).await;
    let proof = f.preview(&second).await;
    let accept = format!("quarantine/{second}/accept");
    f.call(&f.author, &accept, Some(wrong), STALE).await;
    // Deterministically cross the cutoff after the Core edit, before commit.
    sqlx::raw_sql(
        "CREATE FUNCTION expire_offer() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
            UPDATE oe_content_cases SET expires_at=clock_timestamp()
              WHERE task_id=NEW.task_id;
            RETURN NEW;
         END $$;
         CREATE TRIGGER expire_case AFTER INSERT ON history FOR EACH ROW
            WHEN (NEW.event='quarantine.mask_accepted') EXECUTE FUNCTION expire_offer()",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    f.call(&f.author, &accept, Some(proof), STALE).await;
    let original: (String, i64, String, bool, i64) = sqlx::query_as(
        "SELECT t.state,t.revision,t.input->>'request',c.released_at IS NULL,
           (SELECT count(*) FROM oe_audit_evidence e WHERE e.task_id=t.id
              AND e.event IN ('task.revised','quarantine.mask_accepted'))
         FROM tasks t JOIN oe_content_cases c ON c.task_id=t.id WHERE t.id=$1",
    )
    .bind(task)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(
        original,
        (
            "waiting".into(),
            1,
            "Check reference PRIVATE-NUMBER with finance.".into(),
            true,
            0
        )
    );
}
