use super::*;
use openemployee_store::{CollectionGrant, Human};
use tokio::sync::Notify;

mod retention;

#[derive(Default)]
struct Script {
    calls: AtomicUsize,
    entered: Notify,
    resume: Notify,
}

const QUESTION: &str = "What does the private reimbursement policy require?";
const FOLLOW_UP: &str = "Who signs off on it?";
const EVIDENCE: &str = "Reimbursement requires approval by the payroll lead.";
const TITLE: &str = "Please check the travel request.";

impl Script {
    async fn respond(&self, body: Value) -> Json<Value> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert!(body.get("tools").is_none());
        let ctx: Value =
            serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(ctx["allowed_tools"], json!([]));
        let observations = ctx["observations"].as_array().unwrap();
        assert_eq!(observations.len(), 1);
        assert_eq!(observations[0]["text"], EVIDENCE);
        let citation = &observations[0]["citation"];
        let text = match ctx["request"].as_str().unwrap() {
            QUESTION => {
                assert_eq!(ctx["conversation"], json!([]));
                "A reimbursement needs approval."
            }
            FOLLOW_UP => {
                let first = &ctx["conversation"][0];
                assert_eq!(first["message"], QUESTION);
                assert_eq!(first["reply"]["citations"][0]["citation"], *citation);
                self.entered.notify_one();
                self.resume.notified().await;
                "The payroll lead approves it."
            }
            _ => panic!("unexpected model request"),
        };
        let answer = json!({"kind":"answer","text":text,"citations":[{"citation":citation,"quote":EVIDENCE}]});
        Json(
            json!({"choices":[{"message":{"content":answer.to_string()}}],"usage":{"prompt_tokens":69,"completion_tokens":12}}),
        )
    }
}

struct Scenario {
    db: Store,
    admin: Human,
    reader: Uuid,
    seat: Uuid,
    source: Uuid,
    thread: Uuid,
    token: String,
    url: String,
    http: reqwest::Client,
    script: Arc<Script>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Scenario {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Scenario {
    async fn start(pool: sqlx::PgPool) -> Self {
        let db = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = db.seed_fixture().await.unwrap();
        let admin = db.authenticate(&fixture.admin_token).await.unwrap();
        let reader = db
            .add_employee(&admin, "Travel coordinator")
            .await
            .unwrap()
            .id;
        let seat = fixture.seats[0];
        let token = db.employee_session(&admin, reader).await.unwrap();
        sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
            .bind(reader)
            .execute(&pool)
            .await
            .unwrap();
        db.set_requester(&admin, seat, reader, true).await.unwrap();
        let source = db
            .create_collection(&admin, Uuid::new_v4(), "Accounting")
            .await
            .unwrap();
        db.set_collection_grant(
            &admin,
            source,
            1,
            reader,
            Some(CollectionGrant {
                principal_id: reader,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
        db.publish_knowledge(
            &admin,
            source,
            0,
            KnowledgeDocument {
                external_id: "travel".into(),
                source_revision: "current".into(),
                title: "Reimbursement policy".into(),
                url: None,
                authority: KnowledgeUse::Procedure,
                effective_from: None,
                effective_until: None,
                records: vec![KnowledgeRecord {
                    locator: "Expenses".into(),
                    text: EVIDENCE.into(),
                }],
            },
        )
        .await
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        let profile = db.register_model(&admin,RegisterModel{
            profile:serde_json::from_value(json!({"label":"Private","model":"test",
                "endpoint":format!("{host}/model"),"data":{"scope":"all_authorized"},"max_call_micros":5})).unwrap(),
            credential:None
        },None).await.unwrap().id;
        // Spare capacity ensures a duplicate message is caught on its own
        // merits, not because the company already exhausted the budget.
        db.company_budget(&admin, 15).await.unwrap();
        let script = Arc::new(Script::default());
        let model = script.clone();
        let app = crate::api::router(db.clone(), Some(keyring()), Artifacts(None)).route(
            "/model",
            post(move |Json(body): Json<Value>| {
                let model = model.clone();
                async move { model.respond(body).await }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let base = format!("{host}/api/v1/assistant");
        let thread = Uuid::new_v4();
        http.post(&base)
            .bearer_auth(&token)
            .json(&json!({"id":thread,"profile":profile,
            "collection":source,"consent":true}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let s = Self {
            db,
            admin,
            reader,
            seat,
            source,
            thread,
            token,
            url: format!("{base}/{thread}"),
            http,
            script,
            server,
        };
        let first: Value = s
            .post(
                "messages",
                &json!({"message":QUESTION,"expected_revision":0,"request_id":Uuid::new_v4()}),
            )
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(first["revision"], 1);
        assert_eq!(
            first["turns"][0]["reply"]["citations"][0]["quote"],
            EVIDENCE
        );
        s
    }
    fn post(&self, endpoint: &str, body: &Value) -> reqwest::RequestBuilder {
        self.http
            .post(format!("{}/{endpoint}", self.url))
            .bearer_auth(&self.token)
            .json(body)
    }
    fn assignment(&self, revision: i64) -> Value {
        json!({"seat":self.seat,"expected_revision":revision,"request_id":Uuid::new_v4(),
            "share":true,"destination":"worker","title":TITLE})
    }
    async fn count(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM tasks WHERE requester_id=$1")
            .bind(self.reader)
            .fetch_one(self.db.postgres())
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn an_assignment_cannot_overtake_a_follow_up_or_carry_private_context(pool: sqlx::PgPool) {
    let s = Scenario::start(pool.clone()).await;
    let follow_up = json!({"message":FOLLOW_UP,"request_id":Uuid::new_v4(),"expected_revision":1});
    let pending = tokio::spawn(s.post("messages", &follow_up).send());
    tokio::time::timeout(Duration::from_secs(8), s.script.entered.notified())
        .await
        .unwrap();
    assert_eq!(
        s.post("messages", &follow_up)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let early = s.assignment(1);
    let attempted = s.post("handoffs", &early).send().await.unwrap();
    s.script.resume.notify_one();
    let reply: Value = pending
        .await
        .unwrap()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reply["revision"], 2);
    assert_eq!(
        reply["turns"][1]["reply"]["text"],
        "The payroll lead approves it."
    );
    assert_eq!(
        attempted.status(),
        StatusCode::CONFLICT,
        "task sent while follow-up was pending"
    );
    assert_eq!(
        s.post("handoffs", &early).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(s.count().await, 0);
    s.db.company_budget(&s.admin, 10).await.unwrap();
    let ask = json!({"message":FOLLOW_UP,"request_id":Uuid::new_v4(),"expected_revision":2});
    assert_eq!(
        s.post("messages", &ask).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let authorized = s.assignment(2);
    let submit = || s.post("handoffs", &authorized).send();
    let (left, right) = tokio::join!(submit(), submit());
    let first: Value = left
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let retry: Value = right
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["id"], retry["id"]);
    assert_eq!(first["state"], "queued");
    assert_eq!(s.count().await, 1);
    let mut changed = authorized.clone();
    changed["title"] = "Another task".into();
    assert_eq!(
        s.post("handoffs", &changed).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let task: Uuid = serde_json::from_value(first["id"].clone()).unwrap();
    let (seat,requester,title,input,delegated):(Uuid,Uuid,String,Value,bool)=sqlx::query_as(
        "SELECT seat_id,requester_id,title,input,EXISTS (SELECT 1 FROM task_delegations WHERE task_id=$1) FROM tasks WHERE id=$1"
    ).bind(task).fetch_one(&pool).await.unwrap();
    assert_eq!((seat, requester), (s.seat, s.reader));
    assert_eq!(title, TITLE);
    assert_eq!(input, json!({"request":TITLE,"human_review":false}));
    assert!(!delegated);
    s.db.set_collection_grant(&s.admin, s.source, 2, s.reader, None)
        .await
        .unwrap();
    for url in [s.url.clone(), format!("{}/handoffs", s.url)] {
        let denied = s.http.get(url).bearer_auth(&s.token).send().await.unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        assert_eq!(denied.headers()[header::CACHE_CONTROL], "private, no-store");
        assert!(!denied.text().await.unwrap().contains(EVIDENCE));
    }
    for body in [authorized, s.assignment(2)] {
        assert_eq!(
            s.post("handoffs", &body).send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        s.post("messages", &ask).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(s.script.calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        s.db.company_spend(&s.admin)
            .await
            .unwrap()
            .processing_reservations,
        10
    );
    assert_eq!(
        s.http
            .delete(&s.url)
            .bearer_auth(&s.token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(s.count().await, 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn assistant_terms_are_exact_instructions_not_a_promise(pool: sqlx::PgPool) {
    let s = Scenario::start(pool.clone()).await;
    let mut request = s.assignment(1);
    request["outcome"] = json!("Return the approved amount.");
    request["deadline"] = json!("2098-06-03T15:45:00+02:00");
    let mut denied = request.clone();
    for (key, value) in [
        ("share", json!(false)),
        ("deadline", json!("2000-01-01T00:00:00Z")),
        ("deadline", json!("2098-06-03T15:45")),
        ("outcome", json!(" ")),
        ("outcome", json!("two\nlines")),
        ("outcome", json!("é".repeat(501))),
    ] {
        denied[key] = value;
        assert_eq!(
            s.post("handoffs", &denied).send().await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        denied[key] = request[key].clone();
    }
    assert_eq!(s.count().await, 0);
    let create = || s.post("handoffs", &request).send();
    let (a, b) = tokio::join!(create(), create());
    let created: Value = a.unwrap().error_for_status().unwrap().json().await.unwrap();
    let other: Value = b.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(created["id"], other["id"]);
    for (key, value) in [
        ("outcome", json!("Change the amount.")),
        ("deadline", json!("2098-06-04T13:45:00Z")),
        ("deadline", Value::Null),
        ("destination", json!("human_review")),
    ] {
        let mut changed = request.clone();
        changed[key] = value;
        assert_eq!(
            s.post("handoffs", &changed).send().await.unwrap().status(),
            StatusCode::CONFLICT
        );
    }
    let id: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
    assert_eq!(s.count().await, 1);
    let expected = format!(
        "{TITLE}\nRequested outcome: Return the approved amount.\nRequested deadline: 2098-06-03T13:45:00Z"
    );
    let (seat, owner, input, linked): (Uuid, Uuid, Value, bool) = sqlx::query_as(
        "SELECT seat_id,requester_id,input,EXISTS(SELECT FROM commitment_tasks WHERE task_id=$1)
          OR EXISTS(SELECT FROM task_knowledge_dependencies WHERE task_id=$1)
          OR EXISTS(SELECT FROM task_delegations WHERE task_id=$1) FROM tasks WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((seat, owner), (s.seat, s.reader));
    assert_eq!(input, json!({"request":expected,"human_review":false}));
    assert!(!linked);
    assert_eq!(
        s.db.detail(&s.admin, id)
            .await
            .unwrap()
            .instructions
            .as_deref(),
        Some(expected.as_str())
    );
    assert_eq!(s.db.claim().await.unwrap().unwrap().task_id(), id);
    assert_eq!(s.script.calls.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn only_the_confirmed_terms_reach_the_selected_workers_own_planning_context(
    pool: sqlx::PgPool,
) {
    use openemployee_store::{Deploy, SeatBudget};
    let s = Scenario::start(pool.clone()).await;
    let (team_id, role, digest): (Uuid, String, String) =
        sqlx::query_as("SELECT team_id,role,role_digest FROM seats WHERE id=$1")
            .bind(s.seat)
            .fetch_one(&pool)
            .await
            .unwrap();
    let profile = s.db.register_model(&s.admin,RegisterModel{
        profile:serde_json::from_value(json!({"label":"Worker","model":"worker-fixture",
            "endpoint":"http://127.0.0.1:4123/unused","data":{"scope":"all_authorized"},"max_call_micros":0})).unwrap(),
        credential:None
    },None).await.unwrap().id;
    let seat =
        s.db.deploy(
            &s.admin,
            Deploy {
                team_id,
                name: "Requested travel check".into(),
                role,
                digest,
                mode: openemployee_domain::Mode::Supervised,
                primary: profile,
                fallback: None,
                bindings: Default::default(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    s.db.seat_budget(
        &s.admin,
        seat,
        SeatBudget {
            daily_ceiling: 0,
            priority_reserve: 0,
            reserve_priority: 80,
        },
    )
    .await
    .unwrap();
    let mut request = s.assignment(1);
    request["seat"] = json!(seat);
    request["outcome"] = json!("Return the cost estimate.");
    assert_eq!(
        s.post("handoffs", &request).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    s.db.set_requester(&s.admin, seat, s.reader, true)
        .await
        .unwrap();
    let created: Value = s
        .post("handoffs", &request)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let lease = s.db.claim_live().await.unwrap().unwrap();
    assert_eq!(json!(lease.task_id()), created["id"]);
    let plan = s.db.plan_live(&lease).await.unwrap();
    assert_eq!(plan.model.id, profile);
    assert_eq!(
        plan.input,
        json!({"request":format!("{TITLE}\nRequested outcome: Return the cost estimate."),"human_review":false})
    );
    assert!(plan.observations.is_empty() && plan.tools.is_empty() && plan.knowledge.is_none());
    assert_eq!(s.script.calls.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn an_elapsed_deadline_only_allows_recovery_of_the_original_assignment(pool: sqlx::PgPool) {
    let s = Scenario::start(pool.clone()).await;
    let deadline: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT clock_timestamp()+interval '3 seconds'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let mut request = s.assignment(1);
    request["deadline"] = json!(deadline);
    request["destination"] = json!("human_review");
    let send = || s.post("handoffs", &request).send();
    let stored: Value = send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stored["state"], "waiting");
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM seats WHERE id=$1 FOR UPDATE")
        .bind(s.seat)
        .execute(&mut *gate)
        .await
        .unwrap();
    let mut new = request.clone();
    new["request_id"] = json!(Uuid::new_v4());
    let blocked = s.post("handoffs", &new).send();
    let release = async {
        sqlx::query(
            "SELECT pg_sleep(greatest(0,extract(epoch FROM $1::timestamptz-clock_timestamp())))",
        )
        .bind(deadline)
        .execute(&mut *gate)
        .await
        .unwrap();
        gate.commit().await.unwrap();
    };
    let (late, ()) = tokio::join!(blocked, release);
    assert_eq!(late.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
    let replay: Value = send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(replay["id"], stored["id"]);
    assert_eq!(s.count().await, 1);
    assert!(s.db.claim().await.unwrap().is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn a_thread_that_expires_while_the_destination_is_locked_cannot_create_a_task(
    pool: sqlx::PgPool,
) {
    let s = Scenario::start(pool.clone()).await;
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM seats WHERE id=$1 FOR UPDATE")
        .bind(s.seat)
        .execute(&mut *gate)
        .await
        .unwrap();
    sqlx::query("UPDATE assistant_threads SET expires_at=clock_timestamp()+interval '2 seconds' WHERE id=$1")
        .bind(s.thread).execute(&pool).await.unwrap();
    let waiting = s.post("handoffs", &s.assignment(1)).send();
    let (attempt, ()) = tokio::join!(waiting, retention::release_after_expiry(&s, gate));
    assert_eq!(
        attempt.unwrap().status(),
        StatusCode::NOT_FOUND,
        "the thread expired before the destination became available"
    );
    assert_eq!(s.count().await, 0);
    for path in ["", "/handoffs"] {
        assert_eq!(
            s.http
                .get(format!("{}{path}", s.url))
                .bearer_auth(&s.token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        s.post("handoffs", &s.assignment(1))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(s.script.calls.load(Ordering::SeqCst), 1);
}
