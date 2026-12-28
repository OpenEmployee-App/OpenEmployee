use super::*;
use crate::api::CredentialKey;
use axum::Extension;
use hmac::{Hmac, KeyInit, Mac};
use openemployee_store::pull_watch::{Outcome, Reading};

mod reports;

const SECRET: &str = "synthetic-watch-notice-authentication-0001";

fn open(state: &Shared) {
    let mut r = state.lock().unwrap();
    r.rest = rest();
    r.graph = graph();
    r.rest["state"] = json!("open");
    r.rest["draft"] = json!(false);
    r.rest["merged"] = json!(false);
    r.rest["merged_at"] = Value::Null;
    let pr = &mut r.graph["data"]["repository"]["pullRequest"];
    pr["state"] = json!("OPEN");
    pr["merged"] = json!(false);
    pr["mergeCommit"] = Value::Null;
}

fn push(number: i32, head: &str) -> Value {
    let repository = json!({"node_id":"R_345","full_name":REPO});
    json!({"repository":repository,"action":"synchronize","number":number,
        "pull_request":{"number":number,"node_id":format!("PR_{number}"),"head":{"sha":head},
            "base":{"repo":repository},"body":"Company private change text."}})
}

struct Sample {
    run: Run,
    state: Shared,
    client: reqwest::Client,
    token: String,
    visitor: String,
    seat: Uuid,
    base: String,
    cfg: Value,
    http: tokio::task::JoinHandle<()>,
}
impl Drop for Sample {
    fn drop(&mut self) {
        self.http.abort();
    }
}

impl Sample {
    async fn fixture(pool: sqlx::PgPool) -> Self {
        let (run, state) = setup(pool, 1).await;
        open(&state);
        let store = &run.store;
        let admin = &run.admin;
        let token = store.recovery_session(admin.id()).await.unwrap();
        let employee = store.add_employee(admin, "Visitor").await.unwrap();
        let visitor = store.employee_session(admin, employee.id).await.unwrap();
        let (original,team,model):(Uuid,Uuid,Uuid)=sqlx::query_as(
            "SELECT s.id,s.team_id,s.primary_model FROM tasks t JOIN seats s ON s.id=t.seat_id WHERE t.id=$1")
            .bind(run.task).fetch_one(store.postgres()).await.unwrap();
        store.pause_seat(admin, original, true).await.unwrap();
        let mut pack: RolePack = serde_json::from_str(ROLE).unwrap();
        pack.role = "release-reviewer".into();
        pack.capabilities = vec!["governance.pull.review".into()];
        let digest = store.publish_role(admin, pack).await.unwrap();
        let seat = store
            .deploy(
                admin,
                Deploy {
                    team_id: team,
                    name: "Release reviewer".into(),
                    role: "release-reviewer".into(),
                    digest,
                    mode: Mode::Supervised,
                    primary: model,
                    fallback: None,
                    bindings: Default::default(),
                    company_requests: false,
                },
            )
            .await
            .unwrap();
        store.company_budget(admin, 0).await.unwrap();
        store
            .seat_budget(
                admin,
                seat,
                SeatBudget {
                    daily_ceiling: 0,
                    priority_reserve: 0,
                    reserve_priority: 80,
                },
            )
            .await
            .unwrap();
        let app = crate::pull_watch::routes()
            .layer(Extension(CredentialKey(Some(Arc::new(run.key.clone())))))
            .with_state(store.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let http = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let cfg = policy(run.connection);
        let cfg = json!({"seat_id":seat,"connection":run.connection,"repository_id":"R_345","target":"main",
            "ci_config_sha256":cfg["ci_config_sha256"],"minimum_approvals":1,"github":cfg["github"],"webhook_secret":SECRET});
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        Self {
            run,
            state,
            client,
            token,
            visitor,
            seat,
            base,
            cfg,
            http,
        }
    }
    fn configure(&self, owner: &str, cfg: &Value) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}/pull-watches", self.base))
            .bearer_auth(owner)
            .header("idempotency-key", "setup-1")
            .json(cfg)
    }
    async fn create(&self) -> Uuid {
        let response = self.configure(&self.token, &self.cfg).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let data: Value = response.json().await.unwrap();
        assert_eq!(data["state"], "active");
        assert_eq!(data["repository"], REPO);
        assert!(!data.to_string().contains(SECRET));
        serde_json::from_value(data["id"].clone()).unwrap()
    }
    fn notice(
        &self,
        watch: Uuid,
        key: &str,
        event: &str,
        delivery: Uuid,
        payload: &Value,
    ) -> reqwest::RequestBuilder {
        let raw = serde_json::to_vec(payload).unwrap();
        let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
        mac.update(&raw);
        self.client
            .post(format!("{}/ingress/github/pulls/{watch}", self.base))
            .header(
                "x-hub-signature-256",
                format!("sha256={}", hex::encode(mac.finalize().into_bytes())),
            )
            .header("x-github-event", event)
            .header("x-github-delivery", delivery.to_string())
            .header("content-type", "application/json")
            .body(raw)
    }
    async fn trigger(&self, watch: Uuid, event: &str, payload: &Value) {
        assert_eq!(
            self.notice(watch, SECRET, event, Uuid::new_v4(), payload)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::ACCEPTED
        );
    }
    async fn latest(&self, watch: Uuid) -> Value {
        let reply = self
            .client
            .get(format!("{}/pull-watches/{watch}", self.base))
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(reply.headers()["cache-control"], "private, no-store");
        let data: Value = reply.json().await.unwrap();
        for hidden in [
            SECRET,
            TOKEN,
            "Company private",
            "Private PR text",
            "runs-on:",
        ] {
            assert!(!data.to_string().contains(hidden));
        }
        data["items"][0].clone()
    }
    async fn inspect(&self, watch: Uuid, expected: &str) -> Value {
        let step = self
            .run
            .runtime
            .step(&self.run.store, Some(&self.run.key))
            .await
            .unwrap();
        assert_eq!(
            step,
            Step::PullReview {
                seat_id: self.seat,
                watch_id: watch,
                number: 17
            }
        );
        let item = self.latest(watch).await;
        assert_eq!(item["state"], expected, "{item}");
        item
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn pull_watch_due_work_preempts_study_but_retry_backoff_does_not(pool: sqlx::PgPool) {
    use openemployee_store::{
        CallOrigin, CollectionGrant, KnowledgeDocument, KnowledgeRecord, KnowledgeUse,
        study::{Configure, Policy, Topic},
    };
    let sample = Sample::fixture(pool.clone()).await;
    let watch = sample.create().await;
    let store = &sample.run.store;
    let editor = &sample.run.admin;
    let seat = sample.seat;
    let agent: Uuid = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let collection = store
        .create_collection(editor, Uuid::new_v4(), "Team process")
        .await
        .unwrap();
    store
        .set_collection_grant(
            editor,
            collection,
            1,
            agent,
            Some(CollectionGrant {
                principal_id: agent,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    store
        .publish_knowledge(
            editor,
            collection,
            0,
            KnowledgeDocument {
                external_id: "handbook".into(),
                source_revision: "one".into(),
                title: "Handoffs".into(),
                url: None,
                authority: KnowledgeUse::Procedure,
                effective_from: None,
                effective_until: None,
                records: vec![KnowledgeRecord {
                    locator: "Opening".into(),
                    text: "Schedule handoffs on Monday.".into(),
                }],
            },
        )
        .await
        .unwrap();
    store
        .seat_budget(
            editor,
            seat,
            SeatBudget {
                daily_ceiling: 0,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    let study = |expected_revision| {
        store.configure_study(
            editor,
            seat,
            Configure {
                expected_revision,
                policy: Policy {
                    enabled: true,
                    topics: vec![Topic {
                        collection_id: collection,
                        query: "handoffs".into(),
                    }],
                    interval_minutes: 5,
                    daily_searches: 4,
                    daily_ceiling: 0,
                },
            },
        )
    };
    study(0).await.unwrap();
    sample.trigger(watch, "pull_request", &push(17, HEAD)).await;
    assert!(store.claim_study().await.unwrap().is_none());
    assert_eq!(
        store.study_status(editor, seat).await.unwrap()["searches"],
        0
    );
    let claim = store.claim_pull_review().await.unwrap().unwrap();
    assert!(store.claim_study().await.unwrap().is_none());
    store
        .finish_pull_review(
            &claim,
            Reading {
                head: None,
                pull_id: None,
                outcome: Outcome::Unavailable,
                security: None,
            },
        )
        .await
        .unwrap();
    let pending = store.claim_study().await.unwrap().unwrap();
    sample.trigger(watch, "pull_request", &push(17, TIP)).await;
    // Hold the study worker's pool cleanup until a separate executor has
    // tried to claim the urgent work. No polling or scheduler delay.
    let (release, cleanup) = tokio::sync::watch::channel(false);
    let worker = openemployee_store::Store::from_pool(
        sqlx::postgres::PgPoolOptions::new()
            .after_release(move |_, _| {
                let mut cleanup = cleanup.clone();
                Box::pin(async move { Ok(cleanup.wait_for(|ready| *ready).await.is_ok()) })
            })
            .connect_lazy_with((*pool.connect_options()).clone()),
    )
    .await
    .unwrap();
    let refused = worker
        .start_model_call(pending.model.id, CallOrigin::Processing(pending.id))
        .await;
    let urgent = store.claim_pull_review().await;
    release.send_replace(true);
    worker.postgres().close().await;
    assert!(matches!(
        refused,
        Err(openemployee_store::Error::Conflict(_))
    ));
    let urgent = urgent
        .unwrap()
        .expect("interrupted study still locked the seat");
    assert_eq!(urgent.seat_id, seat);
    store
        .finish_pull_review(
            &urgent,
            Reading {
                head: None,
                pull_id: None,
                outcome: Outcome::Unavailable,
                security: None,
            },
        )
        .await
        .unwrap();
    store.finish_study(pending.id, None).await.unwrap();
    assert_eq!(
        store.study_status(editor, seat).await.unwrap()["history"][0]["state"],
        "interrupted"
    );
    sample.trigger(watch, "pull_request", &push(17, HEAD)).await;
    for (revision, rules) in [
        (
            1_i64,
            json!({"deny_model_sources":[format!("connection.{}",sample.run.connection.simple())]}),
        ),
        (2, json!({"require_review":["governance.pull.review"]})),
    ] {
        sqlx::query(
            "INSERT INTO company_control_versions(revision,rules,created_by) VALUES($1,$2,$3)",
        )
        .bind(revision)
        .bind(rules)
        .bind(editor.id())
        .execute(&pool)
        .await
        .unwrap();
        assert!(store.claim_pull_review().await.unwrap().is_none());
        study(revision).await.unwrap();
        let idle = store.claim_study().await.unwrap().unwrap();
        store.finish_study(idle.id, None).await.unwrap();
        assert_eq!(
            store.study_status(editor, seat).await.unwrap()["history"][0]["state"],
            "unavailable"
        );
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn pull_watch_reports_head_bound_security_findings_without_github_writes(pool: sqlx::PgPool) {
    let sample = Sample::fixture(pool.clone()).await;
    let url = format!("{}/pull-watches", sample.base);
    for minimum in [0, 101] {
        let mut invalid = sample.cfg.clone();
        invalid["minimum_approvals"] = json!(minimum);
        assert_eq!(
            sample
                .configure(&sample.token, &invalid)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert_eq!(
        sample
            .configure(&sample.visitor, &sample.cfg)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let watch = sample.create().await;
    assert_eq!(
        sample
            .configure(&sample.token, &sample.cfg)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let mut different = sample.cfg.clone();
    different["minimum_approvals"] = json!(2);
    assert_eq!(
        sample
            .configure(&sample.token, &different)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let list = sample
        .client
        .get(&url)
        .bearer_auth(&sample.token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(list["items"][0]["id"], json!(watch));
    assert_eq!(list["seats"][0]["id"], json!(sample.seat));
    assert_eq!(list["connections"][0]["repository"], REPO);
    assert!(!list.to_string().contains(SECRET));
    assert_eq!(
        sample
            .client
            .get(format!("{url}/{watch}"))
            .bearer_auth(&sample.visitor)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let event = push(17, HEAD);
    let delivery = Uuid::new_v4();
    let send = |key: &str, data: &Value| {
        sample
            .notice(watch, key, "pull_request", delivery, data)
            .send()
    };
    let mut foreign = event.clone();
    foreign["repository"]["node_id"] = json!("R_replaced");
    assert_eq!(
        send(SECRET, &foreign).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send("wrong", &event).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert!(sample.latest(watch).await.is_null());
    assert_eq!(
        send(SECRET, &event).await.unwrap().status(),
        StatusCode::ACCEPTED
    );
    assert_eq!(
        send(SECRET, &event).await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(SECRET, &push(17, TIP)).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(sample.latest(watch).await["state"], "queued");
    let good = sample.inspect(watch, "passed").await;
    assert_eq!(good["head"], HEAD);
    assert_eq!(good["evidence"]["review"]["approvals"], 1);
    assert_eq!(good["evidence"]["github"]["checks"][0]["state"], "passed");
    assert_eq!(good["security"]["state"], "complete", "{good}");
    assert_eq!(good["security"]["head"], HEAD);
    assert_eq!(
        good["security"]["report"]["findings"][0]["file"],
        "src/auth.rs"
    );
    assert_eq!(good["security"]["report"]["findings"][0]["line"], 2);
    assert_eq!(sample.state.lock().unwrap().gets, 4);
    assert_eq!(sample.state.lock().unwrap().queries, 1);
    assert_eq!(
        send(SECRET, &event).await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(sample.latest(watch).await["state"], "passed");

    let rerun =
        json!({"repository":event["repository"],"check_run":{"head_sha":HEAD,"pull_requests":[]}});
    sample.trigger(watch, "check_run", &rerun).await;
    assert!(sample.latest(watch).await["evidence"].is_null());
    sample.state.lock().unwrap().graph["data"]["repository"]["pullRequest"]["statusCheckRollup"]
        ["contexts"]["nodes"][0]["status"] = json!("IN_PROGRESS");
    sample.inspect(watch, "pending").await;
    open(&sample.state);
    sqlx::query("UPDATE github_pull_reviews SET next_check_at=clock_timestamp()")
        .execute(&pool)
        .await
        .unwrap();
    sample.inspect(watch, "passed").await;

    sample
        .trigger(watch, "pull_request_review_thread", &event)
        .await;
    sample.state.lock().unwrap().graph["data"]["repository"]["pullRequest"]["reviewThreads"]["nodes"]
        [0]["isResolved"] = json!(false);
    let blocked = sample.inspect(watch, "blocked").await;
    assert_eq!(blocked["reason"], "open_threads");
    open(&sample.state);
    sample.trigger(watch, "pull_request_review", &event).await;
    sample.state.lock().unwrap().graph["data"]["repository"]["pullRequest"]["latestOpinionatedReviews"]
        ["nodes"][0]["commit"]["oid"] = json!(TIP);
    assert_eq!(
        sample.inspect(watch, "blocked").await["reason"],
        "approvals"
    );
    open(&sample.state);
    sample.trigger(watch, "pull_request", &event).await;
    sample.state.lock().unwrap().rest["head"]["repo"]["node_id"] = json!("R_567");
    sample.inspect(watch, "fork").await;
    open(&sample.state);
    sample.trigger(watch, "pull_request", &event).await;
    sample.state.lock().unwrap().rest["base"]["repo"]["node_id"] = json!("R_567");
    sample.inspect(watch, "unsupported").await;
    open(&sample.state);
    sample.trigger(watch, "pull_request", &event).await;
    sample.state.lock().unwrap().rest["base"]["ref"] = json!("other-branch");
    assert_eq!(
        sample.inspect(watch, "unsupported").await["reason"],
        "target_changed"
    );
    open(&sample.state);
    sample.trigger(watch, "pull_request", &event).await;
    sample.state.lock().unwrap().graph["data"]["repository"]["pullRequest"]["headRefOid"] =
        json!(TIP);
    assert_eq!(
        sample.inspect(watch, "pending").await["reason"],
        "head_changed"
    );
    open(&sample.state);
    sample.state.lock().unwrap().rest["head"]["sha"] = json!(TIP);
    sample.state.lock().unwrap().rest["head"]["repo"]["node_id"] = json!("R_fork");
    sample.trigger(watch, "pull_request", &push(17, TIP)).await;
    let fork = sample.inspect(watch, "fork").await;
    assert_eq!(fork["security"]["state"], "complete");
    assert_eq!(fork["security"]["head"], TIP);
    let (tasks,grants,models,attempts):(i64,i64,i64,i64)=sqlx::query_as("SELECT
        (SELECT count(*) FROM tasks WHERE seat_id=$1),(SELECT count(*) FROM grants WHERE seat_id=$1),
        (SELECT count(*) FROM model_reservations WHERE seat_id=$1),(SELECT count(*) FROM attempts WHERE seat_id=$1)")
        .bind(sample.seat).fetch_one(&pool).await.unwrap();
    assert_eq!((tasks, grants, models, attempts), (0, 0, 0, 0));
    let security_calls: i64 =
        sqlx::query_scalar("SELECT count(*) FROM model_calls WHERE purpose='security_review'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(security_calls, 2);
    let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(sample.seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let usage = sample
        .run
        .store
        .usage_report(
            &sample.run.admin,
            openemployee_store::UsageQuery {
                purpose: Some("security_review".into()),
                team: Some(team),
                seat: Some(sample.seat),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let requests = usage["recent"].as_array().unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert_eq!(request["purpose"], "security_review");
        assert_eq!(request["seat_id"], json!(sample.seat));
        assert!(request["task_id"].is_null());
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn pull_watch_fences_head_changes_crashes_retries_and_revocation(pool: sqlx::PgPool) {
    let sample = Sample::fixture(pool.clone()).await;
    let watch = sample.create().await;
    let store = &sample.run.store;
    let event = push(17, HEAD);
    sample.trigger(watch, "pull_request", &event).await;
    let claim = || store.claim_pull_review();
    let first = claim().await.unwrap().unwrap();
    assert!(claim().await.unwrap().is_none());
    assert!(store.pull_review_access(&first).await.is_ok());
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(json!({"deny_model_sources":["github.pull.diff"]}))
        .bind(sample.run.admin.id())
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        store.prepare_security_review(&first, HEAD).await.unwrap(),
        openemployee_store::pull_watch::SecurityReviewPreparation::SourcePolicy
    ));
    let reserved: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM processing_reservations WHERE purpose='security_review'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reserved, 0);
    sqlx::query("DELETE FROM company_control_versions WHERE revision=1")
        .execute(&pool)
        .await
        .unwrap();
    let permit = match store.prepare_security_review(&first, HEAD).await.unwrap() {
        openemployee_store::pull_watch::SecurityReviewPreparation::Ready(permit) => permit,
        _ => panic!("expected an authorized security review"),
    };
    // A signed push arrives while the older inspection is in flight.
    sample.trigger(watch, "pull_request", &push(17, TIP)).await;
    assert!(
        store
            .start_model_call(
                permit.model.id,
                openemployee_store::CallOrigin::Processing(permit.reservation),
            )
            .await
            .is_err()
    );
    let failed = || Reading {
        head: None,
        pull_id: None,
        outcome: Outcome::Unavailable,
        security: None,
    };
    assert!(store.pull_review_access(&first).await.is_err());
    assert!(store.finish_pull_review(&first, failed()).await.is_err());
    assert_eq!(sample.latest(watch).await["head"], TIP);
    assert_eq!(
        sample.inspect(watch, "pending").await["reason"],
        "head_changed"
    );
    sample.trigger(watch, "pull_request", &event).await;
    let orphan = claim().await.unwrap().unwrap();
    sqlx::query("UPDATE github_pull_reviews SET lease_until=clock_timestamp(),next_check_at=clock_timestamp() WHERE watch_id=$1")
        .bind(watch).execute(&pool).await.unwrap();
    sample.inspect(watch, "passed").await;
    assert!(store.finish_pull_review(&orphan, failed()).await.is_err());
    sqlx::query("UPDATE github_pull_reviews SET checked_at=clock_timestamp()-interval '6 minutes' WHERE watch_id=$1")
        .bind(watch).execute(&pool).await.unwrap();
    let stale = sample.latest(watch).await;
    assert_eq!(stale["state"], "pending");
    assert!(stale["evidence"].is_null());
    sample
        .trigger(
            watch,
            "status",
            &json!({"sha":HEAD,"repository":event["repository"]}),
        )
        .await;
    for i in 0..6 {
        let job = claim().await.unwrap().unwrap();
        store.finish_pull_review(&job, failed()).await.unwrap();
        assert!(claim().await.unwrap().is_none());
        if i < 5 {
            assert!(!sample.latest(watch).await["next_check_at"].is_null());
            sqlx::query(
                "UPDATE github_pull_reviews SET next_check_at=clock_timestamp() WHERE watch_id=$1",
            )
            .bind(watch)
            .execute(&pool)
            .await
            .unwrap();
        }
    }
    assert!(sample.latest(watch).await["next_check_at"].is_null());
    sample.trigger(watch, "pull_request_review", &event).await;
    let live = claim().await.unwrap().unwrap();
    let revoke = |token: &str, revision: i64| {
        sample
            .client
            .delete(format!(
                "{}/pull-watches/{watch}?revision={revision}",
                sample.base
            ))
            .bearer_auth(token)
            .send()
    };
    assert_eq!(
        revoke(&sample.visitor, 1).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        revoke(&sample.token, 2).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        revoke(&sample.token, 1).await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert!(store.pull_review_access(&live).await.is_err());
    assert!(store.finish_pull_review(&live, failed()).await.is_err());
    assert_eq!(
        sample
            .notice(watch, SECRET, "pull_request", Uuid::new_v4(), &event)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert!(claim().await.unwrap().is_none());
    assert_eq!(sample.latest(watch).await["state"], "unavailable");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn pull_watch_recovers_missed_and_reordered_events_with_authoritative_reads(
    pool: sqlx::PgPool,
) {
    let sample = Sample::fixture(pool.clone()).await;
    let watch = sample.create().await;
    let backfill = |actor: &str, key: &str, page: i32| {
        sample
            .client
            .post(format!("{}/pull-watches/{watch}/backfill", sample.base))
            .header("idempotency-key", key)
            .bearer_auth(actor)
            .json(&json!({"revision":1,"page":page}))
            .send()
    };
    assert_eq!(
        backfill(&sample.visitor, "discover", 1)
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    sample.state.lock().unwrap().rest["base"]["repo"]["node_id"] = json!("same_name_foreign");
    assert_eq!(
        backfill(&sample.token, "discover", 1)
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert!(sample.latest(watch).await.is_null());
    open(&sample.state);
    let found = backfill(&sample.token, "discover", 1)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(found, json!({"queued":1,"next":null}));
    sample.inspect(watch, "passed").await;
    assert_eq!(
        backfill(&sample.token, "discover", 1)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        found
    );
    assert_eq!(sample.latest(watch).await["state"], "passed");
    assert_eq!(
        backfill(&sample.token, "discover", 2)
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    // A -> B -> late A. GitHub still reports B. A single conflicting read
    // cannot pass, but the second complete inspection must recover unaided.
    sample.trigger(watch, "pull_request", &push(17, TIP)).await;
    sample.trigger(watch, "pull_request", &push(17, HEAD)).await;
    sample.inspect(watch, "passed").await;
    sample.trigger(watch, "pull_request", &push(17, TIP)).await;
    let pending = sample.inspect(watch, "pending").await;
    assert_eq!(pending["reason"], "head_changed");
    assert!(pending["evidence"].is_null());
    sqlx::query("UPDATE github_pull_reviews SET next_check_at=clock_timestamp()")
        .execute(&pool)
        .await
        .unwrap();
    let resampled = sample.inspect(watch, "passed").await;
    assert_eq!(resampled["head"], HEAD);
    sample.trigger(watch, "pull_request", &push(17, HEAD)).await;
    let store = &sample.run.store;
    let job = store.claim_pull_review().await.unwrap().unwrap();
    store
        .pause_seat(&sample.run.admin, sample.seat, true)
        .await
        .unwrap();
    assert!(store.claim_pull_review().await.unwrap().is_none());
    store
        .pause_seat(&sample.run.admin, sample.seat, false)
        .await
        .unwrap();
    assert!(store.pull_review_access(&job).await.is_err());
    sample.inspect(watch, "passed").await;
}
