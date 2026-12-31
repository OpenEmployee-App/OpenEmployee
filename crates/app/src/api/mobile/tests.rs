use super::*;
use axum::http::StatusCode;
use chrono::Utc;
use openemployee_store::{Keyring, Step};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair},
};
use sha2::{Digest, Sha256};
use std::{io::Write, os::unix::fs::OpenOptionsExt, sync::Arc};

mod alerts;

fn signing_key() -> EcdsaKeyPair {
    let rand = SystemRandom::new();
    let algorithm = &ECDSA_P256_SHA256_ASN1_SIGNING;
    EcdsaKeyPair::from_pkcs8(
        algorithm,
        EcdsaKeyPair::generate_pkcs8(algorithm, &rand)
            .unwrap()
            .as_ref(),
        &rand,
    )
    .unwrap()
}

fn signed_request(
    client: &reqwest::Client,
    base: &str,
    code: &str,
    key: &EcdsaKeyPair,
    nonce: Uuid,
    body: &Value,
) -> reqwest::RequestBuilder {
    let ts = Utc::now().timestamp();
    let signature = key
        .sign(
            &SystemRandom::new(),
            format!("OpenEmployee mobile v1\n{code}\n{nonce}\n{ts}\n{body}").as_bytes(),
        )
        .unwrap();
    client
        .post(format!("{base}/request"))
        .bearer_auth(format!("om_{code}"))
        .header("x-oe-nonce", nonce.to_string())
        .header("x-oe-timestamp", ts.to_string())
        .header("x-oe-signature", hex::encode(signature.as_ref()))
        .json(body)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn mobile_session_binds_ephemeral_key_and_only_reviews_the_current_action(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let task=store.submit(&admin,fixture.seats[0],"Reconcile invoice",
        json!({"resource":"demo/billing/crash-1","field":"status","value":"matched","expected_revision":0}),"mobile-1")
        .await.unwrap();
    assert!(matches!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { .. }
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1/mobile", listener.local_addr().unwrap());
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .mode(0o600)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let keyring = Arc::new(Keyring::load(&path).unwrap());
    std::fs::remove_file(path).unwrap();
    let app = super::super::router(
        store.clone(),
        Some(keyring.clone()),
        crate::artifacts::Artifacts(None),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let verifier = "x".repeat(43);
    let challenge = hex::encode(Sha256::digest(verifier.as_bytes()));
    let authorize = || {
        client
            .post(format!("{base}/authorize"))
            .json(&json!({"challenge":challenge}))
    };
    assert_eq!(
        authorize().send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    // A fallback must not offer a fresh two minutes when the browser
    // session itself will expire sooner.
    sqlx::query("UPDATE sessions SET expires_at=clock_timestamp()+interval '90 seconds'")
        .execute(&pool)
        .await
        .unwrap();
    let grant = authorize()
        .bearer_auth(&fixture.admin_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(grant.headers()[header::CACHE_CONTROL], "private, no-store");
    let remaining: i64 = grant.headers()["x-oe-pairing-lifetime-ms"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=90_000).contains(&remaining));
    let body = grant.json::<Value>().await.unwrap();
    let code = body["code"].as_str().unwrap().to_owned();
    assert_eq!(body, json!({"code":code}));
    let device = signing_key();
    let exchange = |v: &str| {
        client
            .post(format!("{base}/exchange"))
            .json(&json!({
                "code":code,"verifier":v,"public_key":hex::encode(device.public_key().as_ref())
            }))
            .send()
    };
    assert_eq!(
        exchange(&"y".repeat(43)).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(exchange(&verifier).await.unwrap().status(), StatusCode::OK);
    assert_eq!(
        exchange(&verifier).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert!(store.authenticate(&format!("om_{code}")).await.is_err());
    let signed = |key: &EcdsaKeyPair, nonce: Uuid, body: Value| {
        signed_request(&client, &base, &code, key, nonce, &body)
    };
    let desk = json!({"action":"desk"});
    let nonce = Uuid::new_v4();
    assert_eq!(
        signed(&signing_key(), nonce, desk.clone())
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        signed(&device, nonce, desk.clone())
            .json(&json!({"action":"disconnect"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let response = signed(&device, nonce, desk.clone())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let page = response.json::<Value>().await.unwrap();
    assert_eq!(page["reviews"][0]["task_id"], json!(task.id));
    for employee in page["employees"].as_array().unwrap() {
        // The fixture's replay seats cannot execute free-form instructions.
        assert_eq!(employee["can_assign"], false);
        assert!(employee.get("assignment_revision").is_none());
    }
    assert!(!page.to_string().contains(&fixture.admin_token));
    assert_eq!(
        signed(&device, nonce, desk.clone())
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let request = |payload| signed(&device, Uuid::new_v4(), payload).send();
    let destination = "a".repeat(64);
    request(json!({"action":"push","token":destination,"channel":"apns_sandbox"}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT push_token FROM operator_devices WHERE id=$1")
        .bind(Uuid::parse_str(&code).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!sealed.windows(64).any(|s| s == destination.as_bytes()));
    assert!(
        store
            .next_operator_alert(&keyring, "apns", None)
            .await
            .unwrap()
            .is_none()
    );
    // Background jobs do not pass through the HTTP license middleware.
    // A managed device must not read the inbox through a Core-only worker.
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        store
            .next_operator_alert(&keyring, "apns_sandbox", None)
            .await
            .unwrap()
            .is_none()
    );
    sqlx::query("UPDATE operator_devices SET alert_check_at=clock_timestamp()")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        store
            .next_operator_alert(
                &keyring,
                "apns_sandbox",
                Some(|_, _| Box::pin(async { false }))
            )
            .await
            .unwrap()
            .is_none()
    );
    sqlx::query("UPDATE sessions SET proof_kind=NULL WHERE principal_id=$1")
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE operator_devices SET alert_check_at=clock_timestamp()")
        .execute(&pool)
        .await
        .unwrap();
    let alert = store
        .next_operator_alert(&keyring, "apns_sandbox", None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(alert.task, task.id);
    assert_eq!(alert.token.as_str(), destination);
    // A worker crash after the claim cannot cause the same alert to be sent twice.
    sqlx::query("UPDATE operator_devices SET alert_check_at=clock_timestamp()")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        store
            .next_operator_alert(&keyring, "apns_sandbox", None)
            .await
            .unwrap()
            .is_none()
    );
    store.finish_operator_alert(alert.id, true).await.unwrap();
    store.finish_operator_alert(alert.id, false).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT result FROM operator_alerts WHERE id=$1")
            .bind(alert.id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        "accepted"
    );
    let detail = request(json!({"action":"task","id":task.id}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let review = &detail["review"];
    let mut approval = json!({"action":"approve","task":task.id,"revision":task.revision,
        "proposal":review["proposal_id"],"digest":"stale"});
    assert_eq!(
        request(approval.clone()).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    approval["digest"] = review["digest"].clone();
    assert_eq!(
        request(approval.clone()).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        request(approval).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert!(matches!(
        store.fixture_step().await.unwrap(),
        Step::Verified { .. }
    ));
    assert_eq!(
        store.detail(&admin, task.id).await.unwrap().receipts.len(),
        1
    );
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE principal_id=$1")
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        request(desk).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM operator_alerts")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert!(
        store
            .next_operator_alert(&keyring, "apns_sandbox", None)
            .await
            .unwrap()
            .is_none()
    );
    server.abort();
}

struct Phone {
    code: String,
    key: EcdsaKeyPair,
    client: reqwest::Client,
    base: String,
}

impl Phone {
    async fn pair(store: &Store, actor: &openemployee_store::Human, base: &str) -> Self {
        let key = signing_key();
        let verifier = &hex::encode(Sha256::digest(key.public_key().as_ref()))[..43];
        let code = store
            .authorize_device(actor, &Sha256::digest(verifier))
            .await
            .unwrap();
        store
            .pair_device(code, verifier, key.public_key().as_ref())
            .await
            .unwrap();
        Self {
            code: code.to_string(),
            key,
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            base: format!("{base}/api/v1/mobile"),
        }
    }

    async fn call(&self, body: &Value, expected: StatusCode) -> Value {
        let response = signed_request(
            &self.client,
            &self.base,
            &self.code,
            &self.key,
            Uuid::new_v4(),
            body,
        )
        .send()
        .await
        .unwrap();
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        let status = response.status();
        let reply = response.json::<Value>().await.unwrap();
        assert_eq!(status, expected, "{}: {reply}", body["action"]);
        reply
    }

    async fn ok(&self, body: &Value) -> Value {
        self.call(body, StatusCode::OK).await
    }

    async fn revoke_at_journal(&self, pool: &sqlx::PgPool, command: &Value) {
        let mut gate = pool.begin().await.unwrap();
        // Readers can still inspect the work. Only the journal write blocks,
        // after signature validation and after the decision has been staged.
        sqlx::query("LOCK TABLE history IN SHARE MODE")
            .execute(&mut *gate)
            .await
            .unwrap();
        let revoke = async {
            loop {
                let writing: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
                     AND relation='history'::regclass AND mode='RowExclusiveLock'
                     AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
                )
                .fetch_one(&mut *gate)
                .await
                .unwrap();
                if writing {
                    break;
                }
                tokio::task::yield_now().await;
            }
            let updated =
                sqlx::query("UPDATE operator_devices SET revoked_at=clock_timestamp() WHERE id=$1")
                    .bind(Uuid::parse_str(&self.code).unwrap())
                    .execute(&mut *gate)
                    .await
                    .unwrap();
            assert_eq!(updated.rows_affected(), 1);
            gate.commit().await.unwrap();
        };
        tokio::time::timeout(std::time::Duration::from_secs(12), async {
            tokio::join!(self.call(command, StatusCode::UNAUTHORIZED), revoke)
        })
        .await
        .expect("decision must reach the blocked journal and honor revocation");
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn revoked_device_cannot_finish_an_inflight_review(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let person = store.add_employee(&admin, "Reviewer").await.unwrap();
    store
        .add_membership(&admin, person.id, team, "reviewer")
        .await
        .unwrap();
    let reviewer = store
        .authenticate(&store.employee_session(&admin, person.id).await.unwrap())
        .await
        .unwrap();
    let task = store.submit(&admin,seat,"Check a receipt",
        json!({"resource":"demo/billing/late","field":"status","value":"matched","expected_revision":0}),"late")
        .await.unwrap();
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    let review = store
        .detail(&reviewer, task.id)
        .await
        .unwrap()
        .review
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = super::super::router(store.clone(), None, crate::artifacts::Artifacts(None));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for action in ["approve", "reject"] {
        let phone = Phone::pair(&store, &reviewer, &base).await;
        let command = json!({"action":action,"task":task.id,"revision":task.revision,
            "proposal":review.id,"digest":review.digest});
        phone.revoke_at_journal(&pool, &command).await;
        let current = store.detail(&reviewer, task.id).await.unwrap();
        assert_eq!(current.task.state, "waiting_approval");
        assert_eq!(current.review.unwrap().id, review.id);
    }
    let outcome = store
        .submit(&admin, seat, "Check the result", json!({}), "outcome")
        .await
        .unwrap();
    sqlx::query("UPDATE tasks SET state='waiting' WHERE id=$1")
        .bind(outcome.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(include_str!(
        "../../../../store/src/tests/verified-report.sql"
    ))
    .bind(outcome.id)
    .bind("Local readback")
    .execute(&pool)
    .await
    .unwrap();
    let verify = json!({"action":"verify","task":outcome.id,"revision":outcome.revision});
    let phone = Phone::pair(&store, &reviewer, &base).await;
    phone.revoke_at_journal(&pool, &verify).await;
    let counts:(i64,i64,i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM approvals),
                (SELECT count(*) FROM task_outcomes WHERE reviewed_by IS NOT NULL),
                (SELECT count(*) FROM history WHERE event IN ('effect.approved','effect.rejected','task.outcome_verified'))")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(counts, (0, 0, 0));
    let fresh = Phone::pair(&store, &reviewer, &base).await;
    assert_eq!(fresh.ok(&verify).await, json!({"verified":true}));
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn mobile_stop_does_not_require_or_disclose_child_evidence(pool: sqlx::PgPool) {
    use openemployee_domain::swarm::{SwarmPlan, SwarmRisk, SwarmStatus, SwarmTopology};
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let parent = store
        .submit(
            &admin,
            fixture.seats[0],
            "Check the records",
            json!({"request":"Check records"}),
            "stop",
        )
        .await
        .unwrap();
    let mut plan: SwarmPlan = serde_json::from_str(include_str!(
        "../../../../../fixtures/swarms/security-review.json"
    ))
    .unwrap();
    plan.parent_seat = parent.seat_id;
    plan.task_id = Some(parent.id);
    plan.nodes.truncate(1);
    plan.budget.max_parallel = 1;
    plan.topology = SwarmTopology::Parallel;
    let node = &mut plan.nodes[0];
    node.seat_id = None;
    node.role = None;
    node.required_evidence.clear();
    node.risk = SwarmRisk::Write;
    node.capabilities = vec!["fixture.record.put".into()];
    plan.policy.allowed_destinations = vec!["fixture".into()];
    plan.policy.allowed_capabilities = node.capabilities.clone();
    plan.policy.allow_external_writes = true;
    store.create_swarm_plan(&admin, plan.clone()).await.unwrap();
    let run = store.start_swarm_run(&admin, plan.id).await.unwrap().id;
    store
        .set_swarm_status(&admin, run, SwarmStatus::Running)
        .await
        .unwrap();
    store.schedule_swarm(&admin, run).await.unwrap();
    let child = store.swarm_snapshot(&admin, run).await.unwrap().children[0]
        .task_id
        .unwrap();
    sqlx::query("INSERT INTO task_knowledge_dependencies(task_id,citation_id,principal_id,collection_id,
            revision,digest,binding,generation) SELECT $1,gen_random_uuid(),principal_id,gen_random_uuid(),
            1,repeat('a',64),gen_random_uuid(),1 FROM seats WHERE id=$2")
        .bind(child).bind(parent.seat_id).execute(&pool).await.unwrap();
    assert!(store.swarm_snapshot(&admin, run).await.is_err());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = super::super::router(store.clone(), None, crate::artifacts::Artifacts(None));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let stop = json!({"action":"emergency_stop","id":run,"revision":plan.revision});
    let phone = Phone::pair(&store, &admin, &base).await;
    let desk = phone.ok(&json!({"action":"desk"})).await;
    assert_eq!(desk["swarms"][0]["id"], json!(run));
    assert!(!desk["swarms"].to_string().contains(&child.to_string()));
    let mut stale = stop.clone();
    stale["revision"] = json!(plan.revision + 1);
    phone.call(&stale, StatusCode::CONFLICT).await;
    phone.revoke_at_journal(&pool, &stop).await;
    assert_eq!(
        store.mobile_runs(&admin).await.unwrap()[0]["status"],
        "running"
    );
    let outsider = store.add_employee(&admin, "Other operator").await.unwrap();
    let signed = store
        .authenticate(&store.employee_session(&admin, outsider.id).await.unwrap())
        .await
        .unwrap();
    let unauthorized = Phone::pair(&store, &signed, &base).await;
    unauthorized.call(&stop, StatusCode::FORBIDDEN).await;
    let fresh = Phone::pair(&store, &admin, &base).await;
    assert_eq!(fresh.ok(&stop).await, json!({"stopped":true}));
    assert_eq!(
        store.mobile_runs(&admin).await.unwrap()[0]["status"],
        "canceled"
    );
    assert!(store.swarm_snapshot(&admin, run).await.is_err());
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn mobile_dispatch_and_employee_controls(pool: sqlx::PgPool) {
    Box::pin(operator_cycle(pool)).await;
}

async fn operator_cycle(pool: sqlx::PgPool) {
    use openemployee_domain::{
        Mode, RolePack,
        integrations::{DataRule, ModelProfile},
    };
    use openemployee_store::{Deploy, RegisterModel};

    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Test company", "Operator").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&admin, "Billing").await.unwrap();
    let human = async |name: &str| {
        let employee = store.add_employee(&admin, name).await.unwrap();
        let token = store.employee_session(&admin, employee.id).await.unwrap();
        store.authenticate(&token).await.unwrap()
    };
    let requester = human("Requester").await;
    let reviewer = human("Reviewer").await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (record, mut inputs) = tokio::sync::mpsc::unbounded_channel();
    let model = move |Json(body): Json<Value>| async move {
        let prompt: Value =
            serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        record.send(prompt["request"].clone()).unwrap();
        Json(
            json!({"choices":[{"message":{"content":json!({"kind":"hold"}).to_string()}}],
            "usage":{"prompt_tokens":40,"completion_tokens":10,"total_tokens":50}}),
        )
    };
    let app = super::super::router(store.clone(), None, crate::artifacts::Artifacts(None))
        .route("/model", post(model));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let role: RolePack =
        serde_json::from_str(include_str!("../../../../../fixtures/roles/billing.json")).unwrap();
    let digest = store.publish_role(&admin, role.clone()).await.unwrap();
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Local fixture".into(),
                    endpoint: format!("{base}/model"),
                    model: "test/replay".into(),
                    data: DataRule::AllAuthorized,
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: false,
                    max_call_micros: Some(0),
                    teams: Default::default(),
                    seats: Default::default(),
                },
                credential: None,
            },
            None,
        )
        .await
        .unwrap();
    let seat = store
        .deploy(
            &admin,
            Deploy {
                team_id: team.id,
                name: "Lin".into(),
                role: role.role,
                digest,
                mode: Mode::Supervised,
                primary: profile.id,
                fallback: None,
                bindings: Default::default(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    store
        .set_requester(&admin, seat, requester.id(), true)
        .await
        .unwrap();
    let phone = Phone::pair(&store, &requester, &base).await;
    let other = Phone::pair(&store, &reviewer, &base).await;
    let employee = json!({"action":"employee","id":seat});
    let desk = json!({"action":"desk"});
    assert_eq!(phone.ok(&employee).await["employee"]["can_assign"], false);
    store.company_budget(&admin, 0).await.unwrap();
    store
        .seat_budget(
            &admin,
            seat,
            openemployee_store::SeatBudget {
                daily_ceiling: 0,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    let entry = &phone.ok(&desk).await["employees"][0];
    assert_eq!(entry["id"], json!(seat));
    assert_eq!(entry["can_assign"], true);
    assert_eq!(entry["can_pause"], false);
    assert!(entry.get("control_revision").is_none());
    assert_eq!(phone.ok(&employee).await["employee"], *entry);
    let request_id = Uuid::new_v4();
    let lookup = json!({"action":"assignment_status","request_id":request_id});
    assert_eq!(phone.ok(&lookup).await, json!({"task":null}));
    let assignment = json!({"action":"assign_task","seat_id":seat,
        "title":"Review the March statement","instructions":"Compare invoice 4 with the receipt.",
        "revision":entry["assignment_revision"],"request_id":request_id});
    let invalid = |key: &str, value: Value| {
        let mut changed = assignment.clone();
        changed[key] = value;
        changed
    };
    phone
        .call(
            &invalid("request_id", json!(Uuid::nil())),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    phone
        .call(
            &invalid("instructions", json!("   ")),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    phone
        .call(
            &invalid("title", json!("a".repeat(221))),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    phone
        .call(&invalid("unsafe", json!(true)), StatusCode::BAD_REQUEST)
        .await;
    other.call(&assignment, StatusCode::FORBIDDEN).await;

    let (first, second) = tokio::join!(phone.ok(&assignment), phone.ok(&assignment));
    assert_eq!(first, second);
    let task = &first["task"];
    let id: Uuid = serde_json::from_value(task["id"].clone()).unwrap();
    assert_eq!(task["state"], "queued");
    assert_eq!(phone.ok(&lookup).await, first);
    assert_eq!(phone.ok(&employee).await["tasks"], json!([task]));
    assert_eq!(phone.ok(&desk).await["tasks"], json!([task]));
    let detail = phone.ok(&json!({"action":"task","id":id})).await;
    assert_eq!(detail["task"], *task);
    assert_eq!(detail["instructions"], assignment["instructions"]);
    assert_eq!(other.ok(&lookup).await, json!({"task":null}));
    assert_eq!(other.ok(&employee).await["tasks"], json!([]));
    phone
        .call(
            &invalid("title", json!("Different work")),
            StatusCode::CONFLICT,
        )
        .await;
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM intake WHERE task_id=$1),
        (SELECT count(*) FROM history WHERE task_id=$1 AND event='task.assigned')",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (1, 1));

    store
        .add_membership(&admin, reviewer.id(), team.id, "reviewer")
        .await
        .unwrap();
    let manager = &other.ok(&employee).await["employee"];
    assert_eq!(manager["can_assign"], false);
    assert_eq!(manager["can_pause"], true);
    let mut change =
        json!({"action":"pause_employee","id":seat,"revision":manager["control_revision"]});
    phone.call(&change, StatusCode::FORBIDDEN).await;
    let paused = &other.ok(&change).await["employee"];
    assert_eq!(paused["paused"], true);
    assert_eq!(paused["can_resume"], true);
    assert_eq!(phone.ok(&employee).await["employee"]["can_assign"], false);
    assert!(store.claim_live().await.unwrap().is_none());
    change["action"] = json!("resume_employee");
    other.call(&change, StatusCode::CONFLICT).await;
    change["revision"] = paused["control_revision"].clone();
    let resumed = &other.ok(&change).await["employee"];
    assert_eq!(resumed["paused"], false);
    let fresh = invalid("request_id", json!(Uuid::new_v4()));
    phone.call(&fresh, StatusCode::CONFLICT).await;
    store
        .add_membership(&admin, reviewer.id(), team.id, "member")
        .await
        .unwrap();
    change["action"] = json!("pause_employee");
    change["revision"] = resumed["control_revision"].clone();
    other.call(&change, StatusCode::FORBIDDEN).await;
    let runtime = crate::Runtime::new(std::time::Duration::from_secs(5)).unwrap();
    assert_eq!(
        Box::pin(runtime.step(&store, None)).await.unwrap(),
        Step::Held { task_id: id }
    );
    assert_eq!(
        inputs.try_recv().unwrap(),
        json!({"request":assignment["instructions"]})
    );

    let mut fresh = fresh;
    fresh["revision"] = phone.ok(&employee).await["employee"]["assignment_revision"].clone();
    assert!(fresh["revision"].is_i64());
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(json!({"deny_model_sources":["human.request"]}))
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(phone.ok(&employee).await["employee"]["can_assign"], false);
    phone.call(&fresh, StatusCode::CONFLICT).await;
    sqlx::query(
        "INSERT INTO company_control_versions(revision,rules,created_by) VALUES(2,'{}',$1)",
    )
    .bind(admin.id())
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(phone.ok(&employee).await["employee"]["can_assign"], true);
    sqlx::query("UPDATE model_profiles SET unavailable_until=clock_timestamp()+interval '1 hour'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(phone.ok(&desk).await["employees"][0]["can_assign"], false);
    phone.call(&fresh, StatusCode::CONFLICT).await;
    store
        .set_requester(&admin, seat, requester.id(), false)
        .await
        .unwrap();
    phone.call(&fresh, StatusCode::FORBIDDEN).await;
    assert_eq!(phone.ok(&lookup).await["task"]["id"], json!(id));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    server.abort();
}
