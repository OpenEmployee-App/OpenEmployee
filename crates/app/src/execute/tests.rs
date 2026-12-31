use super::*;
use axum::{
    Json, Router,
    extract::State,
    http::HeaderMap,
    routing::{get, post},
};
use openemployee_domain::{Grant, Mode, RolePack, integrations::ModelProfile};
use openemployee_store::{Deploy, NewConnection, RegisterModel};
use sqlx::PgPool;
use std::{
    collections::BTreeSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

const RESOURCE: &str = "invoice-01";
const CAPABILITY: &str = "billing.reconcile";

#[test]
fn extended_brief_windows_respect_the_operators_override() {
    let worker = Runtime::new(Duration::from_secs(10)).unwrap();
    for (tokens, seconds) in [(1024, 10), (4096, 20), (8192, 20)] {
        assert_eq!(worker.brief_timeout(tokens), Duration::from_secs(seconds));
    }
    for limit in [Duration::from_millis(650), Duration::from_secs(55)] {
        let configured = Runtime::new(Duration::from_secs(10))
            .unwrap()
            .with_research_timeout(limit)
            .unwrap();
        for tokens in [1024, 4096, 8192] {
            assert_eq!(configured.brief_timeout(tokens), limit);
        }
    }
}

#[derive(Default)]
struct FixtureProvider {
    writes: AtomicUsize,
    first_write: tokio::sync::Notify,
    acknowledge: tokio::sync::Notify,
    model_calls: AtomicUsize,
    unknown_write: AtomicBool,
    effect: Mutex<Option<Effect>>,
    model_inputs: Mutex<Vec<Value>>,
}

async fn model(State(f): State<Arc<FixtureProvider>>, Json(body): Json<Value>) -> Json<Value> {
    assert!(body.get("reasoning_effort").is_none());
    assert_eq!(body["response_format"], json!({"type":"json_object"}));
    f.model_calls.fetch_add(1, Ordering::SeqCst);
    let data: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    f.model_inputs.lock().unwrap().push(data["request"].clone());
    let next = match data["observations"].as_array().unwrap().first() {
        Some(observed) => {
            json!({"kind":"outcome","report":"Internal evidence review","evidence":[observed["attempt_id"]]})
        }
        None => json!({"kind":"propose","effect":f.effect.lock().unwrap().as_ref().unwrap()}),
    };
    Json(json!({"choices":[{"message":{"content":next.to_string()}}],
        "usage":{"prompt_tokens":50,"completion_tokens":10,"total_tokens":60,
        "prompt_tokens_details":{"cached_tokens":15},"cost":{"total_cost":0.0000015}}}))
}

async fn write(
    State(f): State<Arc<FixtureProvider>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    assert!(Uuid::parse_str(headers["idempotency-key"].to_str().unwrap()).is_ok());
    assert_eq!(body, json!({"status":"matched"}));
    if f.writes.fetch_add(1, Ordering::SeqCst) == 0 {
        f.first_write.notify_one();
        f.acknowledge.notified().await;
    }
    if f.unknown_write.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    Json(json!({"accepted": true}))
}

async fn read(State(f): State<Arc<FixtureProvider>>) -> Json<Value> {
    let done = f.writes.load(Ordering::SeqCst) > 0 && !f.unknown_write.load(Ordering::SeqCst);
    Json(json!({"status":if done {"matched"} else {"open"}}))
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn supervised_write_shadow_preview_and_uncertain_recovery(pool: PgPool) {
    // The SQLx harness otherwise carries every phase of this long scenario
    // in its own future, overflowing the default debug test thread stack.
    Box::pin(invoice_cycle(pool)).await;
}

fn dispute(live: Uuid, revision: i64) -> openemployee_store::FollowUp {
    openemployee_store::FollowUp {
        revision,
        seat_id: live,
        title: "Review disputed payment date".into(),
        instructions: "Compare the date with the new receipt.".into(),
        conflicting_evidence: true,
    }
}

async fn delayed_ack(
    store: &Store,
    f: &FixtureProvider,
    admin: &openemployee_store::Human,
    requester: &openemployee_store::Human,
    task: Uuid,
    seat: Uuid,
) -> Uuid {
    // Hold an actual HTTP acknowledgement after the provider observes the
    // update. Neither an impatient requester nor an owner can race the receipt.
    let sender = Runtime::new(Duration::from_secs(20)).unwrap();
    let db = store.clone();
    let dispatch = tokio::spawn(async move { Box::pin(sender.step(&db, None)).await });
    {
        tokio::time::timeout(Duration::from_secs(10), f.first_write.notified())
            .await
            .unwrap();
        let now = store.detail(requester, task).await.unwrap();
        assert!(now.request_actions.is_none() && now.receipts.is_empty());
        let revision = now.task.revision;
        assert!(matches!(
            store
                .revise(requester, task, revision, "Replace", json!({}))
                .await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            store.cancel(requester, task, revision).await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            store
                .close_manually(admin, task, revision, "Already sent")
                .await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            store
                .follow_up(requester, task, dispute(seat, revision), "dispute")
                .await,
            Err(Error::Conflict(_))
        ));
        assert!(store.claim_live().await.unwrap().is_none());
        assert_eq!(f.writes.load(Ordering::SeqCst), 1);
        f.acknowledge.notify_one();
    }
    let Step::Verified {
        task_id,
        attempt_id,
    } = dispatch.await.unwrap().unwrap()
    else {
        panic!("the late provider confirmation must settle the original attempt")
    };
    assert_eq!(task_id, task);
    attempt_id
}

async fn invoice_cycle(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Test company", "Operator").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&admin, "Billing").await.unwrap();
    let employee = store
        .add_employee(&admin, "Billing requester")
        .await
        .unwrap();
    let token = store.employee_session(&admin, employee.id).await.unwrap();
    let requester = store.authenticate(&token).await.unwrap();
    let mut role: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/billing.json")).unwrap();
    role.capabilities = vec![CAPABILITY.to_owned()];
    let digest = store.publish_role(&admin, role.clone()).await.unwrap();

    let f = Arc::<FixtureProvider>::default();
    let server = Router::new()
        .route("/model", post(model))
        .route("/items/invoice-01", get(read).patch(write))
        .with_state(f.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, server).await.unwrap();
    });
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Deterministic mock".into(),
                    endpoint: format!("{endpoint}/model"),
                    model: "test/replay".into(),
                    data: openemployee_domain::integrations::DataRule::AllAuthorized,
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: false,
                    max_call_micros: Some(2),
                    teams: BTreeSet::new(),
                    seats: BTreeSet::new(),
                },
                credential: None,
            },
            None,
        )
        .await
        .unwrap();
    let connection = store.register_connection(&admin, NewConnection {
        team_id:Some(team.id),label:"Fixture HTTP ledger".into(),
        provider:"test".into(),endpoint,credential:None,
        operations:vec![serde_json::from_value(json!({
            "capability":CAPABILITY,"method":"patch",
            "path":[{"kind":"literal","text":"items"},{"kind":"resource"}],
            "arguments":{"status":{"kind":"text","required":true,"allowed":["matched"]}},
            "body":{"status":{"$arg":"status"}},
            "idempotency_header":"idempotency_key",
            "verification":{"kind":"readback","path":[{"kind":"literal","text":"items"},{"kind":"resource"}],"pointer":"/status","argument":"status"}
        })).unwrap()]
    }, None).await.unwrap();
    let binding = store
        .allow_binding(
            &admin,
            team.id,
            Grant {
                capability: CAPABILITY.into(),
                connection: connection.id,
                resource: RESOURCE.into(),
                include_children: false,
                require_review: false,
                expires_at: None,
                arguments: Default::default(),
            },
        )
        .await
        .unwrap();
    let deploy = |mode| Deploy {
        team_id: team.id,
        name: format!("{mode:?} worker"),
        role: role.role.clone(),
        digest: digest.clone(),
        mode,
        primary: profile.id,
        fallback: None,
        bindings: BTreeSet::from([binding]),
        company_requests: true,
    };
    let shadow = store.deploy(&admin, deploy(Mode::Shadow)).await.unwrap();
    let live = store
        .deploy(&admin, deploy(Mode::Supervised))
        .await
        .unwrap();
    use openemployee_store::SeatBudget;
    store.company_budget(&admin, 8).await.unwrap();
    for (seat, ceiling) in [(shadow, 2), (live, 4)] {
        store
            .seat_budget(
                &admin,
                seat,
                SeatBudget {
                    daily_ceiling: ceiling,
                    priority_reserve: 2,
                    reserve_priority: 80,
                },
            )
            .await
            .unwrap();
    }
    *f.effect.lock().unwrap() = Some(Effect {
        capability: CAPABILITY.into(),
        target: openemployee_domain::Target {
            connection: connection.id,
            resource: RESOURCE.into(),
        },
        arguments: BTreeMap::from([("status".into(), json!("matched"))]),
    });
    let runtime = Runtime::new(Duration::from_secs(1)).unwrap();
    // Construct the large executor future in one frame, outside the scenario.
    let step = || Box::pin(runtime.step(&store, None));
    store.set_source_rules(&admin,shadow,serde_json::from_value(json!({
        "expected_revision":0,
        "rules":[
            {"id":"redact-prefix","source":"human.request","literal":"PRIVATE","mode":"redact"},
            {"id":"redact-marker","source":"human.request","literal":"PRIVATE-FIXTURE","mode":"redact"},
            {"id":"redact-tail","source":"human.request","literal":"TURE-007","mode":"redact"},
            {"id":"report-marker","source":"human.request","literal":"VISIBLE-FIXTURE"},
            {"id":"blocked-marker","source":"human.request","literal":"BLOCKED-FIXTURE","mode":"block"}
        ]
    })).unwrap()).await.unwrap();
    let blocked = store
        .submit(
            &requester,
            shadow,
            "Required content",
            json!({"note":"BLOCKED-FIXTURE"}),
            "blocked",
        )
        .await
        .unwrap();
    assert_eq!(
        step().await.unwrap(),
        Step::Held {
            task_id: blocked.id
        }
    );
    assert_eq!(f.model_calls.load(Ordering::SeqCst), 0);
    let preview = store
        .submit(
            &requester,
            shadow,
            "Shadow invoice",
            json!({"note":"PRIVATE-FIXTURE-007 VISIBLE-FIXTURE"}),
            "shadow",
        )
        .await
        .unwrap();
    assert_eq!(
        step().await.unwrap(),
        Step::Preview {
            task_id: preview.id
        }
    );
    assert_eq!(f.writes.load(Ordering::SeqCst), 0);
    assert_eq!(
        f.model_inputs.lock().unwrap()[0]["note"],
        "[redacted] VISIBLE-FIXTURE"
    );
    let task = store
        .submit(&requester, live, "Review invoice", json!({}), "live")
        .await
        .unwrap();
    assert_eq!(
        step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    let review = store.detail(&admin, task.id).await.unwrap().review.unwrap();
    assert_eq!(
        review.connection_label.as_deref(),
        Some("Fixture HTTP ledger")
    );
    assert!(
        store
            .detail(&requester, task.id)
            .await
            .unwrap()
            .review
            .is_none()
    );
    assert!(
        store
            .approve(&requester, review.id, &review.digest)
            .await
            .is_err()
    );
    store
        .approve(&admin, review.id, &review.digest)
        .await
        .unwrap();
    let claim = store.claim_live().await.unwrap().unwrap();
    assert_eq!(claim.task_id(), task.id);
    assert!(
        store
            .set_interrupt_priority(&requester, live, None, Some(80))
            .await
            .is_err()
    );
    store
        .set_interrupt_priority(&admin, live, None, Some(80))
        .await
        .unwrap();
    assert!(
        store
            .set_interrupt_priority(&admin, live, None, Some(90))
            .await
            .is_err()
    );
    let urgent = store
        .submit(&requester, live, "Deadline conflict", json!({}), "urgent")
        .await
        .unwrap();
    store
        .set_priority(&admin, urgent.id, urgent.revision, 80)
        .await
        .unwrap();
    let prior_calls = f.model_calls.load(Ordering::SeqCst);
    assert_eq!(
        Box::pin(runtime.run(&store, &claim, None)).await.unwrap(),
        Step::Yielded { task_id: task.id }
    );
    assert!(store.prepare_live(&claim, review.id).await.is_err());
    assert_eq!(f.writes.load(Ordering::SeqCst), 0);
    let paused = store.detail(&admin, task.id).await.unwrap();
    assert_eq!(paused.task.state, "queued");
    assert_eq!(paused.pinned_model, Some(profile.id));
    assert!(paused.receipts.is_empty());
    assert!(
        store
            .detail(&requester, task.id)
            .await
            .unwrap()
            .scheduling
            .is_none()
    );
    let first = store.claim_live().await.unwrap().unwrap();
    assert_eq!(first.task_id(), urgent.id);
    store.hold(&first, "dependency").await.unwrap();
    let attempt_id = Box::pin(delayed_ack(&store, &f, &admin, &requester, task.id, live)).await;
    assert_eq!(f.model_calls.load(Ordering::SeqCst), prior_calls);
    assert_eq!(
        step().await.unwrap(),
        Step::OutcomeReview { task_id: task.id }
    );
    assert_eq!(f.writes.load(Ordering::SeqCst), 1);
    let owner = store.detail(&admin, task.id).await.unwrap();
    assert!(owner.outcome.is_some());
    assert!(
        store
            .detail(&requester, task.id)
            .await
            .unwrap()
            .outcome
            .is_none()
    );
    store
        .verify_outcome(
            &admin,
            task.id,
            owner.task.revision,
            Some("The invoice was matched."),
        )
        .await
        .unwrap();
    let shared = store.detail(&requester, task.id).await.unwrap();
    assert_eq!(
        shared.shared_result.as_deref(),
        Some("The invoice was matched.")
    );
    assert!(shared.receipts.is_empty());
    assert_eq!(shared.task.state, "done");
    let cited = owner.receipts[0].attempt_id;
    assert_eq!(cited, attempt_id);
    let (a, b) = Box::pin(async {
        tokio::join!(
            store.follow_up(
                &requester,
                task.id,
                dispute(live, shared.task.revision),
                "dispute"
            ),
            store.follow_up(
                &requester,
                task.id,
                dispute(live, shared.task.revision),
                "dispute"
            ),
        )
    })
    .await;
    let correction = a.unwrap();
    assert_eq!(b.unwrap().id, correction.id);
    store
        .cancel(&requester, correction.id, correction.revision)
        .await
        .unwrap();
    let disputed = store.detail(&requester, task.id).await.unwrap();
    assert_eq!(disputed.task, shared.task);
    assert_eq!(disputed.shared_result, shared.shared_result);
    let links = disputed.request_actions.unwrap().links;
    assert_eq!(links.len(), 1);
    assert!(links[0].conflicting_evidence && links[0].state == "canceled");
    assert_eq!(f.writes.load(Ordering::SeqCst), 1);
    let learned = store
        .record_fact(
            &admin,
            task.id,
            openemployee_store::RecordFact {
                name: "invoice.status".into(),
                source_attempt: cited,
                pointer: "/status".into(),
                days: 7,
            },
        )
        .await
        .unwrap();
    assert_eq!(learned.value, "matched");
    assert_eq!(learned.source_attempt, cited);
    assert!(store.seat_facts(&requester, live).await.is_err());
    assert_eq!(store.seat_facts(&admin, live).await.unwrap().len(), 1);
    let pinned: Uuid = sqlx::query_scalar("SELECT pinned_model FROM tasks WHERE id=$1")
        .bind(task.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(pinned, profile.id);

    let uncertain = store
        .submit(&requester, live, "Another invoice", json!({}), "uncertain")
        .await
        .unwrap();
    store
        .set_priority(&admin, uncertain.id, uncertain.revision, 80)
        .await
        .unwrap();
    assert_eq!(
        step().await.unwrap(),
        Step::AwaitingApproval {
            task_id: uncertain.id
        }
    );
    let review = store
        .detail(&admin, uncertain.id)
        .await
        .unwrap()
        .review
        .unwrap();
    store
        .approve(&admin, review.id, &review.digest)
        .await
        .unwrap();
    f.unknown_write.store(true, Ordering::SeqCst);
    let Step::Reconciliation {
        task_id,
        attempt_id,
    } = step().await.unwrap()
    else {
        panic!("write should be uncertain")
    };
    assert_eq!(task_id, uncertain.id);
    assert_eq!(step().await.unwrap(), Step::Idle);
    assert_eq!(f.writes.load(Ordering::SeqCst), 2);
    let held = store.detail(&admin, uncertain.id).await.unwrap();
    assert_eq!(held.task.state, "needs_reconciliation");
    let check = held.result_check.unwrap();
    assert_eq!(check.attempt_id, attempt_id);
    assert_eq!(check.connection_label, "Fixture HTTP ledger");
    let requester_view = store.detail(&requester, uncertain.id).await.unwrap();
    assert!(!requester_view.can_review && requester_view.result_check.is_none());
    assert!(requester_view.request_actions.is_none());
    assert!(matches!(
        store
            .follow_up(
                &requester,
                uncertain.id,
                dispute(live, requester_view.task.revision),
                "unsettled"
            )
            .await,
        Err(Error::Conflict(_))
    ));
    let denied = store
        .submit(&admin, shadow, "Over budget", json!({}), "budget")
        .await
        .unwrap();
    store
        .set_priority(&admin, denied.id, denied.revision, 95)
        .await
        .unwrap();
    assert_eq!(step().await.unwrap(), Step::Held { task_id: denied.id });
    assert_eq!(f.model_calls.load(Ordering::SeqCst), 4);

    assert!(
        runtime
            .reconcile(&store, &requester, attempt_id, None)
            .await
            .is_err()
    );
    assert!(
        !runtime
            .reconcile(&store, &admin, attempt_id, None)
            .await
            .unwrap()
    );
    f.unknown_write.store(false, Ordering::SeqCst);
    assert!(
        runtime
            .reconcile(&store, &admin, attempt_id, None)
            .await
            .unwrap()
    );
    assert_eq!(f.writes.load(Ordering::SeqCst), 2);
    let confirmed = store.detail(&admin, uncertain.id).await.unwrap();
    assert_eq!(confirmed.receipts.len(), 1);
    assert!(confirmed.result_check.is_none());

    // The Core executor keeps installed restrictions even with no license component.
    sqlx::query("INSERT INTO company_control_versions VALUES(1,$1,$2,clock_timestamp())")
        .bind(json!({"deny_model_sources":["human.request"]}))
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    store.company_budget(&admin, 32).await.unwrap();
    store
        .seat_budget(
            &admin,
            live,
            SeatBudget {
                daily_ceiling: 32,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    let restricted = store
        .submit(&admin, live, "Sensitive intake", json!({}), "policy")
        .await
        .unwrap();
    store
        .set_priority(&admin, restricted.id, restricted.revision, 100)
        .await
        .unwrap();
    assert_eq!(
        step().await.unwrap(),
        Step::Held {
            task_id: restricted.id
        }
    );
    assert_eq!(f.model_calls.load(Ordering::SeqCst), 4);
    store
        .revoke(&admin, openemployee_store::Revocable::Binding, binding)
        .await
        .unwrap();
    assert!(store.seat_facts(&admin, live).await.unwrap().is_empty());
    use openemployee_store::UsageQuery;
    let company = store
        .usage_report(&admin, UsageQuery::default())
        .await
        .unwrap();
    let total = company["series"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["dimension"] == "total")
        .unwrap();
    assert_eq!(total["calls"], 4);
    assert_eq!(total["input_tokens"], 200);
    assert_eq!(total["output_tokens"], 40);
    assert_eq!(total["cached_tokens"], 60);
    assert_eq!(total["reported_nanos"], 6000);
    assert_eq!(total["unpriced"], 0);
    assert!(company["recent"][0]["task_id"].is_null());
    assert!(!company.to_string().contains("FIXTURE"));
    let query = || UsageQuery {
        team: Some(team.id),
        seat: Some(shadow),
        ..Default::default()
    };
    assert!(store.usage_report(&requester, query()).await.is_err());
    store
        .add_membership(&admin, employee.id, team.id, "owner")
        .await
        .unwrap();
    let scoped = store.usage_report(&requester, query()).await.unwrap();
    let budget = |priority| SeatBudget {
        daily_ceiling: 8,
        priority_reserve: 2,
        reserve_priority: priority,
    };
    let observed = || openemployee_store::BudgetGuard::Reviewed(Some(budget(80)));
    store.seat_budget(&admin, shadow, budget(80)).await.unwrap();
    assert!(matches!(
        store
            .set_seat_budget(&requester, shadow, budget(70), observed())
            .await,
        Err(Error::Denied)
    ));
    store
        .set_seat_budget(&admin, shadow, budget(90), observed())
        .await
        .unwrap();
    assert!(matches!(
        store
            .set_seat_budget(&admin, shadow, budget(70), observed())
            .await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(scoped["recent"].as_array().unwrap().len(), 1);
    assert_eq!(scoped["recent"][0]["task_id"], preview.id.to_string());
    assert!(scoped["budget"].is_null());
    assert!(!scoped.to_string().contains("127.0.0.1"));
    assert!(
        store
            .usage_report(&requester, UsageQuery::default())
            .await
            .is_err()
    );
    let hidden = store.add_team(&admin, "Other").await.unwrap();
    assert!(
        store
            .usage_report(
                &requester,
                UsageQuery {
                    team: Some(hidden.id),
                    ..Default::default()
                }
            )
            .await
            .is_err()
    );
    assert!(
        store
            .model_rates(&requester, profile.id, Some((0, None)))
            .await
            .is_err()
    );
    store
        .add_membership(&admin, employee.id, team.id, "reviewer")
        .await
        .unwrap();
    assert!(store.usage_report(&requester, query()).await.is_err());
    server.abort();
}

#[test]
fn provider_contracts_accept_only_expected_resource_shape() {
    use openemployee_domain::presets::Preset::*;
    let presets = [
        MicrosoftGraph,
        GoogleGmail,
        GoogleCalendar,
        GoogleDrive,
        Slack,
        Teams,
        Linear,
        JiraCloud,
        JiraDataCenter,
        GithubIssues,
        GithubDelivery,
        GitlabDelivery,
    ];
    for provider in presets {
        for operation in provider.operations() {
            assert!(operation.validate().is_ok(), "{provider:?}: {operation:?}");
        }
    }

    let mut query = openemployee_domain::presets::linear_issue_read();
    assert_eq!(query.effect_kind(), openemployee_domain::EffectKind::Read);
    query
        .body
        .insert("query".into(), json!("mutation Substituted { other }"));
    assert!(query.validate().is_err());
    assert_eq!(query.effect_kind(), openemployee_domain::EffectKind::Write);
    let mut reply = json!({"data":{"issue":{"id":"uuid-1","identifier":"OPS-7","assignee":null}}});
    assert_eq!(tracker_assignee("linear", "OPS-7", &reply), Some(None));
    assert_eq!(tracker_assignee("linear", "uuid-1", &reply), Some(None));
    assert_eq!(tracker_assignee("linear", "OPS-8", &reply), None);
    reply["errors"] = json!([{"message":"partial result"}]);
    assert_eq!(tracker_assignee("linear", "OPS-7", &reply), None);

    let teams = Teams.operations().remove(0);
    let mut effect = Effect {
        capability: "chat.channel.read".into(),
        target: openemployee_domain::Target {
            connection: Uuid::new_v4(),
            resource: "team-1/19:channel-2@thread.tacv2".into(),
        },
        arguments: BTreeMap::new(),
    };
    teams.validate_effect(&effect).unwrap();
    let url = path(
        Url::parse(Teams.default_endpoint().unwrap()).unwrap(),
        &teams.path,
        &effect,
        None,
    )
    .unwrap();
    assert_eq!(
        url.path(),
        "/v1.0/teams/team-1/channels/19:channel-2@thread.tacv2"
    );
    effect.target.resource = "team-1/channels/other".into();
    assert!(teams.validate_effect(&effect).is_err());
    effect.target.resource = "team-1/..".into();
    assert!(teams.validate_effect(&effect).is_err());

    let jira = JiraCloud.operations().remove(0);
    effect.capability = jira.capability.clone();
    effect.target.resource = "APP-17".into();
    jira.validate_effect(&effect).unwrap();
    let endpoint = Url::parse("https://jira-company.example/").unwrap();
    assert_eq!(
        path(endpoint.clone(), &jira.path, &effect, None)
            .unwrap()
            .path(),
        "/rest/api/3/issue/APP-17"
    );
    assert_eq!(
        path(
            endpoint,
            &JiraDataCenter.operations()[0].path,
            &effect,
            None
        )
        .unwrap()
        .path(),
        "/rest/api/2/issue/APP-17"
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn authoritative_tracker_fences_prior_owner_and_preserves_commitments(pool: PgPool) {
    tracker_cycle(pool, openemployee_domain::presets::Preset::JiraCloud).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn linear_query_fences_old_assignee_and_recovers_after_hold(pool: PgPool) {
    tracker_cycle(pool, openemployee_domain::presets::Preset::Linear).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn jira_data_center_tracker_uses_v2_names_and_fences_stale_work(pool: PgPool) {
    tracker_cycle(pool, openemployee_domain::presets::Preset::JiraDataCenter).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn github_tracker_uses_issue_number_and_exact_assignee(pool: PgPool) {
    tracker_cycle(pool, openemployee_domain::presets::Preset::GithubIssues).await;
}

const LINEAR_ISSUE: &str = "08a6c119-b0eb-4959-8276-3ac1252289fa";

#[test]
fn tracker_identity_rejects_keys_in_place_of_provider_ids() {
    assert!(tracker_identity("github.issues", &json!({"number":7})).is_none());
    assert!(tracker_identity("github.issues", &json!({"id":0})).is_none());
    for id in ["OPS-7", "0", "007", "-7"] {
        assert!(tracker_identity("jira.cloud", &json!({"id":id})).is_none());
        assert!(tracker_identity("jira.data_center", &json!({"id":id})).is_none());
    }
    for id in ["OPS-7", "00000000-0000-0000-0000-000000000000"] {
        assert!(tracker_identity("linear", &json!({"data":{"issue":{"id":id}}})).is_none());
    }
}

async fn notify_fixture(
    store: &Store,
    admin: &openemployee_store::Human,
    connection: Uuid,
    task: Uuid,
    provider: &str,
) {
    use axum::{Extension, http::StatusCode};
    use hmac::{Hmac, KeyInit, Mac};
    use openemployee_store::NotificationConfig;
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let path = std::env::temp_dir().join(format!("oe-tracker-{}", Uuid::new_v4()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .mode(0o600)
        .create_new(true)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Arc::new(Keyring::load(&path).unwrap());
    std::fs::remove_file(path).unwrap();
    let secret = "fixture-signing-key";
    let config = store
        .configure_tracker_notifications(
            admin,
            connection,
            Some((
                NotificationConfig {
                    source_id: if provider == "linear" {
                        "fixture-org"
                    } else {
                        "42"
                    }
                    .into(),
                    signing_secret: secret.into(),
                },
                &key,
            )),
        )
        .await;
    if provider == "jira.data_center" {
        assert!(config.is_err());
        assert!(store.tracker_notification_access(connection).await.is_err());
        return;
    }
    config.unwrap();
    // In the same repository, another issue's number and global ID
    // deliberately overlap the two unrelated fields of the moved issue.
    let collision: Option<Uuid> = if provider == "github.issues" {
        Some(sqlx::query_scalar(
            "WITH other AS (
                 INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
                 SELECT gen_random_uuid(),seat_id,requester_id,'Unrelated issue','{}','waiting'
                 FROM tasks WHERE id=$1 RETURNING id)
             INSERT INTO tracker_links(task_id,connection_id,external_item,upstream_id,
                 synced_at,next_sync_at,upstream_assignee)
             SELECT id,$2,'671','8',clock_timestamp(),clock_timestamp()+interval '1 day','person:one'
             FROM other RETURNING task_id")
             .bind(task).bind(connection).fetch_one(store.postgres()).await.unwrap())
    } else {
        None
    };
    let count =
        || sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks").fetch_one(store.postgres());
    let before = count().await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/{}", listener.local_addr().unwrap(), connection);
    let router = Router::new()
        .route("/{id}", post(crate::tracker_notifications::event))
        .layer(Extension(crate::api::CredentialKey(Some(key))))
        .with_state(store.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let (signature, prefix, event, body) = match provider {
        "linear" => (
            "linear-signature",
            "",
            "linear-delivery",
            json!({"type":"Issue","organizationId":"fixture-org","webhookTimestamp":Utc::now().timestamp_millis(),
              "data":{"id":LINEAR_ISSUE,"identifier":"MOVED-8","assignee":{"id":"unmapped"}}}),
        ),
        "jira.cloud" => (
            "x-hub-signature",
            "sha256=",
            "x-atlassian-webhook-identifier",
            json!({"webhookEvent":"jira:issue_updated","issue":{"id":"671","key":"MOVED-8",
                "fields":{"project":{"id":"42"},"assignee":{"accountId":"person:two"}}}}),
        ),
        "github.issues" => (
            "x-hub-signature-256",
            "sha256=",
            "x-github-delivery",
            json!({"action":"assigned","repository":{"id":42},
                "issue":{"id":671,"number":8,"assignees":[{"login":"person:two"}]}}),
        ),
        _ => unreachable!(),
    };
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send = |key: &str, delivery: &str, payload: &Value| {
        let bytes = serde_json::to_vec(payload).unwrap();
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(key.as_bytes()).unwrap();
        mac.update(&bytes);
        client
            .post(&url)
            .header(
                signature,
                format!("{prefix}{}", hex::encode(mac.finalize().into_bytes())),
            )
            .header(event, delivery)
            .body(bytes)
    };
    assert_eq!(
        send("wrong", "one", &body).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert!(
        store
            .tracker_health(admin, task)
            .await
            .unwrap()
            .unwrap()
            .fresh
    );
    assert_eq!(
        send(secret, "one", &body).send().await.unwrap().status(),
        StatusCode::OK
    );
    assert!(
        !store
            .tracker_health(admin, task)
            .await
            .unwrap()
            .unwrap()
            .fresh
    );
    let revision = || {
        sqlx::query_scalar::<_, i64>("SELECT revision FROM tracker_links WHERE task_id=$1")
            .bind(task)
            .fetch_one(store.postgres())
    };
    let first = revision().await.unwrap();
    for delivery in ["one", "two"] {
        assert_eq!(
            send(secret, delivery, &body).send().await.unwrap().status(),
            StatusCode::OK
        );
    }
    let mut changed = body.clone();
    changed["action"] = json!("different");
    assert_eq!(
        send(secret, "one", &changed).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(first, revision().await.unwrap());
    assert_eq!(count().await.unwrap(), before);
    if let Some(other) = collision {
        assert!(
            store
                .tracker_health(admin, other)
                .await
                .unwrap()
                .unwrap()
                .fresh
        );
        // A number-only callback still wakes exactly that address.
        let legacy = json!({"repository":{"id":42},"issue":{"number":671}});
        assert_eq!(
            send(secret, "old-format", &legacy)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert!(
            !store
                .tracker_health(admin, other)
                .await
                .unwrap()
                .unwrap()
                .fresh
        );
        assert_eq!(first, revision().await.unwrap());
        sqlx::query("UPDATE tasks SET state='closed' WHERE id=$1")
            .bind(other)
            .execute(store.postgres())
            .await
            .unwrap();
    }
    store
        .configure_tracker_notifications(admin, connection, None)
        .await
        .unwrap();
    assert_eq!(
        send(secret, "three", &changed)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    server.abort();
}

pub(super) async fn start_tracker_study(
    store: &Store,
    admin: &openemployee_store::Human,
    seat: Uuid,
) -> (Uuid, openemployee_store::ModelMeter) {
    use openemployee_store::{
        CollectionGrant, KnowledgeDocument, KnowledgeRecord, KnowledgeUse, SeatBudget,
        study::{Configure, Policy, Topic},
    };
    let collection = store
        .create_collection(admin, Uuid::new_v4(), "Tracker procedures")
        .await
        .unwrap();
    let principal_id = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(store.postgres())
        .await
        .unwrap();
    store
        .set_collection_grant(
            admin,
            collection,
            1,
            principal_id,
            Some(CollectionGrant {
                principal_id,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    store
        .publish_knowledge(
            admin,
            collection,
            0,
            KnowledgeDocument {
                external_id: "policy".into(),
                source_revision: "1".into(),
                title: "Ownership".into(),
                url: None,
                authority: KnowledgeUse::Procedure,
                effective_from: None,
                effective_until: None,
                records: vec![KnowledgeRecord {
                    locator: "Tickets".into(),
                    text: "Check ownership in the tracker.".into(),
                }],
            },
        )
        .await
        .unwrap();
    store.company_budget(admin, 100).await.unwrap();
    store
        .seat_budget(
            admin,
            seat,
            SeatBudget {
                daily_ceiling: 12,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    store
        .configure_study(
            admin,
            seat,
            Configure {
                expected_revision: 0,
                policy: Policy {
                    enabled: true,
                    topics: vec![Topic {
                        collection_id: collection,
                        query: "ownership".into(),
                    }],
                    interval_minutes: 5,
                    daily_searches: 1,
                    daily_ceiling: 12,
                },
            },
        )
        .await
        .unwrap();
    let reading = store.claim_study().await.unwrap().unwrap();
    assert_eq!(reading.seat_id, seat);
    let meter = store
        .start_model_call(reading.model.id, CallOrigin::Processing(reading.id))
        .await
        .unwrap();
    (reading.id, meter)
}

fn github_assignment(repo: &str, actor: &str) -> axum::response::Response {
    use axum::{
        http::{StatusCode, header},
        response::IntoResponse,
    };
    let login = match actor {
        "person:one" | "person:two" | "unmapped" => actor,
        // Every disputed record would transfer work if it were trusted.
        _ => "person:two",
    };
    let mut issue = json!({"id":671,"number":7,"repository_url":repo,"url":format!("{repo}/issues/7"),
        "assignees":[{"login":login}]});
    match actor {
        "replaced" => issue["id"] = json!(672),
        "unassigned" => issue["assignees"] = json!([]),
        "wrong-item" => issue["number"] = json!(8),
        "other-repo" => issue["repository_url"] = json!(format!("{repo}-other")),
        "other-url" => issue["url"] = json!(format!("{repo}-other/issues/7")),
        "pull-request" => issue["pull_request"] = json!({"url":format!("{repo}/pulls/7")}),
        "incomplete" => {
            issue.as_object_mut().unwrap().remove("repository_url");
        }
        "partial" => return (StatusCode::PARTIAL_CONTENT, Json(issue)).into_response(),
        "ranged" => {
            return ([(header::CONTENT_RANGE, "bytes 0-80/160")], Json(issue)).into_response();
        }
        _ => {}
    }
    Json(issue).into_response()
}

async fn tracker_cycle(pool: PgPool, preset: openemployee_domain::presets::Preset) {
    use openemployee_store::{Track, TrackerBinding};
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store
        .bootstrap("Tracker fixture", "Operator")
        .await
        .unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&admin, "Internal Operations").await.unwrap();
    let actors = Arc::new(Mutex::new("person:one".to_string()));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut endpoint = format!("http://{}", socket.local_addr().unwrap());
    if preset.provider() == "github.issues" {
        endpoint.push_str("/repos/example/desk");
    }
    let (read_path, resource) = match preset.provider() {
        "github.issues" => ("/repos/example/desk/issues/7", "7"),
        "jira.data_center" => ("/rest/api/2/issue/OPS-7", "OPS-7"),
        _ => ("/rest/api/3/issue/OPS-7", "OPS-7"),
    };
    let serve=Router::new().route(read_path,get({
        let actors=actors.clone();
        let repo=endpoint.clone();
        move ||{
            let actor=actors.lock().unwrap().clone();
            let repo=repo.clone();
            async move {
                use axum::response::IntoResponse;
                match actor.as_str() {
                    "throttle"=>(axum::http::StatusCode::TOO_MANY_REQUESTS,[("retry-after","123")]).into_response(),
                    _ if preset.provider()=="github.issues"=> github_assignment(&repo,&actor),
                    "wrong-item"=>Json(json!({"key":"NO-1","fields":{"assignee":null}})).into_response(),
                    "unassigned"=>Json(json!({"id":"671","key":"OPS-7","fields":{"assignee":null}})).into_response(),
                    _=>{
                        let field = if preset.provider()=="jira.data_center" {"name"} else {"accountId"};
                        let (id, owner) = if actor=="replaced" {("672", "person:two")} else {("671",actor.as_str())};
                        Json(json!({"id":id,"key":"OPS-7","fields":{"assignee":{(field):owner}}})).into_response()
                    }
                }
            }
        }
    })).route("/graphql",post({
        let actors=actors.clone();
        move |Json(body):Json<Value>| {
            let actor=actors.lock().unwrap().clone();
            async move {
                assert!(body["query"].as_str().unwrap().starts_with("query OpenEmployeeIssue("));
                assert!(matches!(body["variables"]["id"].as_str(), Some("OPS-7" | LINEAR_ISSUE)));
                if actor=="throttle" {
                    return Json(json!({"errors":[{"extensions":{"code":"RATELIMITED"}}]}));
                }
                if actor=="wrong-item" {
                    return Json(json!({"data":{"issue":{"id":"NO-1","identifier":"NO-1","assignee":null}}}));
                }
                if actor=="unassigned" {
                    return Json(json!({"data":{"issue":{"id":LINEAR_ISSUE,"identifier":"OPS-7","assignee":null}}}));
                }
                let (id, owner) = if actor=="replaced" {("a35f3229-0c4e-4ad3-9444-6a9e5bebcb79", "person:two")} else {(LINEAR_ISSUE,actor.as_str())};
                Json(json!({"data":{"issue":{"id":id,"identifier":"OPS-7","title":"Onboarding","assignee":{"id":owner}}}}))
            }
        }
    }));
    let server = tokio::spawn(async move {
        axum::serve(socket, serve).await.unwrap();
    });
    let tracker = store
        .register_connection(
            &admin,
            NewConnection {
                team_id: Some(team.id),
                label: "Fixture tracker".into(),
                provider: preset.provider().into(),
                endpoint: endpoint.clone(),
                credential: None,
                operations: preset.operations(),
            },
            None,
        )
        .await
        .unwrap();
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Unused fixture model".into(),
                    endpoint,
                    model: "fixture".into(),
                    data: openemployee_domain::integrations::DataRule::AllAuthorized,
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
    let mut role: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/operations.json")).unwrap();
    role.capabilities = vec!["tracker.issue.read".into()];
    let digest = store.publish_role(&admin, role.clone()).await.unwrap();
    let tracker_grant = async |resource: &str| {
        store
            .allow_binding(
                &admin,
                team.id,
                Grant {
                    capability: "tracker.issue.read".into(),
                    connection: tracker.id,
                    resource: resource.into(),
                    include_children: false,
                    require_review: false,
                    expires_at: None,
                    arguments: Default::default(),
                },
            )
            .await
            .unwrap()
    };
    let mut bindings = BTreeSet::from([tracker_grant(resource).await]);
    if preset.provider() == "linear" {
        bindings.insert(tracker_grant(LINEAR_ISSUE).await);
    }
    let mut seats = Vec::new();
    for (name, id) in [
        ("First agent", "person:one"),
        ("Second agent", "person:two"),
    ] {
        let seat = store
            .deploy(
                &admin,
                Deploy {
                    team_id: team.id,
                    name: name.into(),
                    role: role.role.clone(),
                    digest: digest.clone(),
                    mode: Mode::Shadow,
                    primary: profile.id,
                    fallback: None,
                    bindings: bindings.clone(),
                    company_requests: false,
                },
            )
            .await
            .unwrap();
        store
            .bind_tracker_assignee(
                &admin,
                tracker.id,
                TrackerBinding {
                    external_actor: id.into(),
                    seat_id: seat,
                },
            )
            .await
            .unwrap();
        seats.push(seat);
    }
    let task = store
        .submit(&admin, seats[0], "Tracked work", json!({}), "tracked")
        .await
        .unwrap();
    let promise = store
        .create_commitment(
            &admin,
            task.id,
            "Close onboarding",
            Utc::now() + chrono::Duration::hours(1),
        )
        .await
        .unwrap();
    let choices = store.tracker_choices(&admin, task.id).await.unwrap();
    assert_eq!(choices.len(), bindings.len());
    assert!(
        choices
            .iter()
            .any(|item| item.connection == tracker.id && item.resource == resource)
    );
    store
        .link_tracker(
            &admin,
            task.id,
            Track {
                confirm_upstream_id: None,
                revision: task.revision,
                connection: tracker.id,
                resource: resource.into(),
            },
        )
        .await
        .unwrap();
    assert!(
        store
            .tracker_choices(&admin, task.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(store.claim_live().await.unwrap().is_none());
    let runtime = Runtime::new(Duration::from_secs(1)).unwrap();
    // Both links may be registered before either poll has seen the stable ID.
    let alias = if preset.provider() == "linear" {
        let alias = store
            .submit(&admin, seats[0], "Also linked by UUID", json!({}), "alias")
            .await
            .unwrap();
        store
            .link_tracker(
                &admin,
                alias.id,
                Track {
                    confirm_upstream_id: None,
                    connection: tracker.id,
                    revision: alias.revision,
                    resource: LINEAR_ISSUE.into(),
                },
            )
            .await
            .unwrap();
        Some(alias)
    } else {
        None
    };
    runtime.track(&store, task.id, None).await.unwrap();
    if let Some(alias) = alias {
        runtime.track(&store, alias.id, None).await.unwrap();
        let rejected = store
            .tracker_health(&admin, alias.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            rejected.last_failure.as_deref(),
            Some("issue_already_linked")
        );
        assert!(!rejected.fresh && rejected.upstream_assignee.is_none());
        assert_eq!(
            store.detail(&admin, alias.id).await.unwrap().task.seat_id,
            seats[0]
        );
    }
    let old = store.claim_live().await.unwrap().unwrap();
    let force_due = || {
        sqlx::query("UPDATE tracker_links SET next_sync_at=clock_timestamp() WHERE task_id=$1")
            .bind(task.id)
            .execute(&pool)
    };
    if preset.provider() == "linear" {
        let proposal = store
            .propose(
                &old,
                Effect {
                    capability: "tracker.issue.read".into(),
                    target: openemployee_domain::Target {
                        connection: tracker.id,
                        resource: resource.into(),
                    },
                    arguments: Default::default(),
                },
            )
            .await
            .unwrap();
        let Preparation::Dispatch(permit) = store.prepare_live(&old, proposal).await.unwrap()
        else {
            panic!("approved read did not dispatch")
        };
        let result = runtime.exchange(&store, &old, &permit, None).await;
        force_due().await.unwrap();
        let stale = store.claim_tracker(task.id).await.unwrap().unwrap();
        notify_fixture(&store, &admin, tracker.id, task.id, preset.provider()).await;
        assert!(
            store
                .observe_tracker(stale, LINEAR_ISSUE, Some("person:one".into()))
                .await
                .is_err()
        );
        assert!(store.pending_proposal(&old).await.is_err());
        store.finish_live(&old, *permit, result).await.unwrap();
        let detail = store.detail(&admin, task.id).await.unwrap();
        assert_eq!(detail.receipts.len(), 1);
        assert!(detail.receipts[0].verified);
        assert!(store.claim_live().await.unwrap().is_none());
        assert_eq!(
            store.detail(&admin, task.id).await.unwrap().task.seat_id,
            seats[0]
        );
    } else {
        force_due().await.unwrap();
        if preset.provider() == "jira.data_center" {
            notify_fixture(&store, &admin, tracker.id, task.id, preset.provider()).await;
        } else {
            let stale = store.claim_tracker(task.id).await.unwrap().unwrap();
            notify_fixture(&store, &admin, tracker.id, task.id, preset.provider()).await;
            assert!(
                store
                    .observe_tracker(stale, "671", Some("person:two".into()))
                    .await
                    .is_err()
            );
            assert!(store.pending_proposal(&old).await.is_err());
            assert_eq!(
                store.detail(&admin, task.id).await.unwrap().task.seat_id,
                seats[0]
            );
        }
    }
    if preset.provider() == "github.issues" {
        for disputed in [
            "other-repo",
            "other-url",
            "pull-request",
            "incomplete",
            "partial",
            "ranged",
        ] {
            *actors.lock().unwrap() = disputed.into();
            runtime.poll_trackers(&store, None).await.unwrap();
            let status = store
                .tracker_health(&admin, task.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                store.detail(&admin, task.id).await.unwrap().task.seat_id,
                seats[0],
                "{disputed}: matching issue number transferred work without repository proof"
            );
            assert!(!status.fresh);
            assert_eq!(status.last_failure.as_deref(), Some("invalid_response"));
            assert_eq!(status.upstream_assignee.as_deref(), Some("person:one"));
            assert!(store.pending_proposal(&old).await.is_err());
            assert_eq!(
                store.commitments(&admin).await.unwrap()[0].seat_id,
                seats[0]
            );
            force_due().await.unwrap();
        }
    }
    *actors.lock().unwrap() = "replaced".into();
    runtime.poll_trackers(&store, None).await.unwrap();
    let bad = store
        .tracker_health(&admin, task.id)
        .await
        .unwrap()
        .unwrap();
    assert!(!bad.fresh, "same address now resolves to a different issue");
    assert_eq!(bad.last_failure.as_deref(), Some("issue_identity_changed"));
    let identity = if preset.provider() == "linear" {
        LINEAR_ISSUE
    } else {
        "671"
    };
    assert_eq!(bad.upstream_id.as_deref(), Some(identity));
    assert_eq!(bad.upstream_assignee.as_deref(), Some("person:one"));
    assert_eq!(
        store.detail(&admin, task.id).await.unwrap().task.seat_id,
        seats[0]
    );
    force_due().await.unwrap();
    let (study, meter) = start_tracker_study(&store, &admin, seats[1]).await;
    *actors.lock().unwrap() = "person:two".into();
    runtime.poll_trackers(&store, None).await.unwrap();
    assert_eq!(
        store.detail(&admin, task.id).await.unwrap().task.seat_id,
        seats[1]
    );
    assert!(store.pending_proposal(&old).await.is_err());
    assert_eq!(store.commitments(&admin).await.unwrap()[0].id, promise.id);
    assert_eq!(
        store.commitments(&admin).await.unwrap()[0].seat_id,
        seats[0]
    );

    *actors.lock().unwrap() = "unmapped".into();
    force_due().await.unwrap();
    runtime.poll_trackers(&store, None).await.unwrap();
    assert_eq!(
        store.detail(&admin, task.id).await.unwrap().task.state,
        "waiting"
    );
    assert!(store.claim_live().await.unwrap().is_none());
    let held = store.detail(&admin, task.id).await.unwrap().task.revision;
    // The tracker withdrew this assignment before the destination acquired a
    // lease. The late reply is still billable, but it cannot teach the worker.
    let entry = openemployee_store::handbook::Entry {
        section: openemployee_store::handbook::Section::Procedure,
        title: "Issue assignment".into(),
        guidance: "Check ownership in the tracker.".into(),
    };
    let usage = openemployee_store::TokenUsage {
        input: 50,
        output: 12,
        cached: None,
        reasoning: None,
    };
    store
        .finish_model_call(meter, CallStatus::Success, Some(usage), None)
        .await
        .unwrap();
    store.finish_study(study, Some(entry)).await.unwrap();
    let history = store.study_status(&admin, seats[1]).await.unwrap();
    assert_eq!(history["history"][0]["state"], "interrupted");
    assert!(history["history"][0].get("proposal").is_none());
    let charged: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_calls
        WHERE processing_id=$1 AND status='success' AND input_tokens=50 AND output_tokens=12",
    )
    .bind(study)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(charged, 1);
    force_due().await.unwrap();
    runtime.poll_trackers(&store, None).await.unwrap();
    assert_eq!(
        store.detail(&admin, task.id).await.unwrap().task.revision,
        held
    );
    *actors.lock().unwrap() = "unassigned".into();
    force_due().await.unwrap();
    runtime.track(&store, task.id, None).await.unwrap();
    let unassigned = store
        .tracker_health(&admin, task.id)
        .await
        .unwrap()
        .unwrap();
    assert!(unassigned.fresh && unassigned.suspended && unassigned.upstream_assignee.is_none());
    assert!(store.claim_live().await.unwrap().is_none());
    let waiting = store.detail(&admin, task.id).await.unwrap().task;
    assert_eq!(waiting.state, "waiting");
    assert_eq!(waiting.seat_id, seats[1]);
    *actors.lock().unwrap() = "person:one".into();
    force_due().await.unwrap();
    runtime.poll_trackers(&store, None).await.unwrap();
    assert_eq!(
        store.detail(&admin, task.id).await.unwrap().task.seat_id,
        seats[0]
    );
    let claimed = store.claim_live().await.unwrap().unwrap();
    assert_eq!(claimed.task_id(), task.id);
    assert_eq!(
        store.commitments(&admin).await.unwrap()[0].seat_id,
        seats[0]
    );
    let resumed = store.detail(&admin, task.id).await.unwrap().task;
    force_due().await.unwrap();
    runtime.track(&store, task.id, None).await.unwrap();
    assert_eq!(
        store.detail(&admin, task.id).await.unwrap().task.revision,
        resumed.revision
    );
    assert!(store.pending_proposal(&claimed).await.is_ok());
    *actors.lock().unwrap() = "throttle".into();
    force_due().await.unwrap();
    runtime.poll_trackers(&store, None).await.unwrap();
    let status = store
        .tracker_health(&admin, task.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.failures, 1);
    assert_eq!(status.last_failure.as_deref(), Some("throttled"));
    assert!(status.fresh);
    let expected = if preset.provider() == "linear" {
        30
    } else {
        123
    };
    assert!((status.next_sync_at - status.last_failed_at.unwrap()).num_seconds() >= expected - 1);
    force_due().await.unwrap();
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    assert!(restarted.due_trackers().await.unwrap().is_empty());
    assert!(restarted.claim_tracker(task.id).await.unwrap().is_none());
    sqlx::query("UPDATE connections SET tracker_retry_at=NULL WHERE id=$1")
        .bind(tracker.id)
        .execute(&pool)
        .await
        .unwrap();
    *actors.lock().unwrap() = "wrong-item".into();
    runtime.poll_trackers(&restarted, None).await.unwrap();
    assert!(store.pending_proposal(&claimed).await.is_err());
    let status = store
        .tracker_health(&admin, task.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.failures, 2);
    assert!(!status.fresh);
    assert_eq!(status.upstream_assignee.as_deref(), Some("person:one"));
    assert_eq!(status.last_failure.as_deref(), Some("invalid_response"));
    assert!((status.next_sync_at - status.last_failed_at.unwrap()).num_seconds() >= 59);
    *actors.lock().unwrap() = "person:two".into();
    force_due().await.unwrap();
    runtime.poll_trackers(&restarted, None).await.unwrap();
    let status = store
        .tracker_health(&admin, task.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.failures, 0);
    assert!(status.fresh && status.last_failure.is_none());
    assert_eq!(
        store.detail(&admin, task.id).await.unwrap().task.seat_id,
        seats[1]
    );
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn search_requires_exact_review_and_never_sends_blocked_queries(pool: PgPool) {
    Box::pin(search_cycle(
        pool,
        openemployee_domain::presets::Preset::Searxng,
    ))
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn managed_search_binds_credential_and_applies_egress_checks(pool: PgPool) {
    Box::pin(search_cycle(
        pool,
        openemployee_domain::presets::Preset::BraveSearch,
    ))
    .await;
}

async fn search_cycle(pool: PgPool, preset: openemployee_domain::presets::Preset) {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let path = std::env::temp_dir().join(format!("oe-search-{}", Uuid::new_v4()));
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    let managed = preset.provider() == "brave.search";
    let store = Store::from_pool(pool).await.unwrap();
    let session = store.bootstrap("Search fixture", "Operator").await.unwrap();
    let admin = store.authenticate(&session).await.unwrap();
    let team = store.add_team(&admin, "Research").await.unwrap();
    let f = Arc::<FixtureProvider>::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let redirects = Arc::new(AtomicUsize::new(0));
    let app=Router::new().route("/model",post(model)).with_state(f.clone())
        .route("/other-provider", get({
            let redirects = redirects.clone();
            move || {
                redirects.fetch_add(1,Ordering::SeqCst);
                async { Json(json!({"results":[]})) }
            }
        }))
        .route(if managed{"/res/v1/web/search"}else{"/search"},get({
            let count=calls.clone();
            move |headers:HeaderMap,axum::extract::Query(q):axum::extract::Query<std::collections::HashMap<String,String>>|{
                let count=count.clone();
                async move {
                    use axum::response::{IntoResponse, Redirect};
                    assert!(headers.get("authorization").is_none());
                    if managed {
                        assert_eq!(headers["x-subscription-token"],"fixture-search-key");
                        assert_eq!(q["count"],"8");
                        assert_eq!(q["text_decorations"],"false");
                    } else {
                        assert!(headers.get("x-subscription-token").is_none());
                        assert_eq!(q["format"],"json");
                    }
                    count.fetch_add(1,Ordering::SeqCst);
                    // Raw JSON preserves duplicate keys that json! would collapse.
                    if let Some(raw) = ambiguous_search_reply(&q["q"], managed) {
                        return ([(axum::http::header::CONTENT_TYPE,"application/json")],raw).into_response();
                    }
                    let reply = |page:Value| if managed {json!({"web":page})} else {page};
                    let ok = json!({"url":"https://example.com/example","title":"Public example",
                        "description":"Example only.","content":"Example only."});
                    let unsafe_url = json!({"url":"javascript:void(0)","title":"Discarded"});
                    let body = match q["q"].as_str() {
                        "redirect test" => return Redirect::temporary("/other-provider").into_response(),
                        "throttle" => return (axum::http::StatusCode::TOO_MANY_REQUESTS,
                            [("retry-after","90")],"private provider message").into_response(),
                        "disabled" => return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response(),
                        "denied" => return axum::http::StatusCode::FORBIDDEN.into_response(),
                        "ranged" => return ([("content-range","items 0-0/2")],Json(reply(json!({"results":[ok]})))).into_response(),
                        "malformed" => reply(json!({"results":[ok,{"title":"Missing address"}]})),
                        "invalid text" => reply(json!({"results":[{"url":"https://example.com","title":"bad\0title"}]})),
                        "contradiction" if managed => json!({"query":{"original":"contradiction","more_results_available":true},"web":{"results":[]}}),
                        "contradiction" => json!({"number_of_results":1,"results":[]}),
                        "filtered" => reply(json!({"results":[unsafe_url]})),
                        "missing" => reply(json!({})),
                        "degraded" if managed => reply(json!({"partial":true,"results":[ok]})),
                        "degraded" => json!({"results":[],"unresponsive_engines":[["example","timeout"]]}),
                        "mismatch" if managed => json!({"query":{"original":"other"},"web":{"results":[ok]}}),
                        "mismatch" => json!({"query":"other","results":[ok]}),
                        "empty" if managed => json!({"query":{"original":"empty"},"web":{"results":[]}}),
                        "empty" => json!({"query":"empty","results":[],"unresponsive_engines":[]}),
                        "nine" => reply(json!({"results":vec![ok;9]})),
                        "private-echo" => reply(json!({"results":[ok],
                            "ignored":{"extra":headers["x-subscription-token"].to_str().unwrap()}})),
                        "synthetic invoice reconciliation" => reply(json!({"results":[ok,unsafe_url]})),
                        _ => panic!("unexpected public search"),
                    };
                    Json(body).into_response()
                }
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let connection = store
        .register_connection(
            &admin,
            NewConnection {
                team_id: Some(team.id),
                label: "Local search fixture".into(),
                provider: preset.provider().into(),
                endpoint: url.clone(),
                credential: managed.then(|| "fixture-search-key".into()),
                operations: preset.operations(),
            },
            Some(&key),
        )
        .await
        .unwrap();
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Fixture".into(),
                    endpoint: format!("{url}/model"),
                    model: "fixture".into(),
                    data: openemployee_domain::integrations::DataRule::AllAuthorized,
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
    let mut pack: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/billing.json")).unwrap();
    pack.capabilities = vec!["web.search".into()];
    let digest = store.publish_role(&admin, pack.clone()).await.unwrap();
    let binding = store
        .allow_binding(
            &admin,
            team.id,
            Grant {
                capability: "web.search".into(),
                connection: connection.id,
                resource: "public".into(),
                include_children: false,
                require_review: false,
                expires_at: None,
                arguments: Default::default(),
            },
        )
        .await
        .unwrap();
    let seat = store
        .deploy(
            &admin,
            Deploy {
                team_id: team.id,
                name: "Search worker".into(),
                role: pack.role,
                digest,
                mode: Mode::Shadow,
                primary: profile.id,
                fallback: None,
                bindings: BTreeSet::from([binding]),
                company_requests: false,
            },
        )
        .await
        .unwrap();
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
    store.set_source_rules(&admin,seat,serde_json::from_value(json!({"expected_revision":0,"rules":[
        {"id":"private-marker","source":"egress.web.search","literal":"PRIVATE-MARKER","mode":"block"}
    ]})).unwrap()).await.unwrap();
    let propose = |q: &str| Effect {
        capability: "web.search".into(),
        target: openemployee_domain::Target {
            connection: connection.id,
            resource: "public".into(),
        },
        arguments: BTreeMap::from([("query".into(), json!(q))]),
    };
    *f.effect.lock().unwrap() = Some(propose("send PRIVATE-MARKER"));
    let blocked = store
        .submit(&admin, seat, "Private lookup", json!({}), "blocked")
        .await
        .unwrap();
    let runtime = Runtime::new(Duration::from_secs(10)).unwrap();
    let run = || Box::pin(runtime.step(&store, Some(&key)));
    assert_eq!(
        run().await.unwrap(),
        Step::Held {
            task_id: blocked.id
        }
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let denied = store.detail(&admin, blocked.id).await.unwrap();
    assert_eq!(
        denied.wait,
        Some(openemployee_store::TaskWait::AccessDenied)
    );
    assert!(denied.review.is_none() && denied.receipts.is_empty());

    let mut unexpected = propose("synthetic invoice reconciliation");
    unexpected
        .arguments
        .insert("extra".into(), json!("not reviewed"));
    *f.effect.lock().unwrap() = Some(unexpected);
    let malformed = store
        .submit(
            &admin,
            seat,
            "Unrecognized search input",
            json!({}),
            "extra",
        )
        .await
        .unwrap();
    assert_eq!(
        run().await.unwrap(),
        Step::Held {
            task_id: malformed.id
        }
    );
    assert!(
        store
            .detail(&admin, malformed.id)
            .await
            .unwrap()
            .review
            .is_none()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    *f.effect.lock().unwrap() = Some(propose("synthetic invoice reconciliation"));
    let public = store
        .submit(&admin, seat, "Public lookup", json!({}), "public")
        .await
        .unwrap();
    assert_eq!(
        run().await.unwrap(),
        Step::AwaitingApproval { task_id: public.id }
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let review = store
        .detail(&admin, public.id)
        .await
        .unwrap()
        .review
        .unwrap();
    assert_eq!(
        review.connection_label.as_deref(),
        Some(if managed {
            "Brave Search / Local search fixture"
        } else {
            "SearXNG / Local search fixture"
        })
    );
    // A second compatible destination is still a different recipient.
    let endpoint = |address: String| {
        sqlx::query("UPDATE connections SET endpoint=$2 WHERE id=$1")
            .bind(connection.id)
            .bind(address)
            .execute(store.postgres())
    };
    endpoint("http://127.0.0.1:1".into()).await.unwrap();
    assert!(
        store
            .detail(&admin, public.id)
            .await
            .unwrap()
            .review
            .is_none()
    );
    assert!(
        store
            .approve(&admin, review.id, &review.digest)
            .await
            .is_err()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    endpoint(url.clone()).await.unwrap();
    store
        .approve(&admin, review.id, &review.digest)
        .await
        .unwrap();
    assert!(matches!(run().await.unwrap(),Step::Verified{task_id,..} if task_id==public.id));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let detail = store.detail(&admin, public.id).await.unwrap();
    assert!(detail.receipts[0].public_search);
    assert_eq!(detail.receipts[0].evidence["filtered"], 1);
    assert_eq!(detail.receipts[0].evidence["returned"], 2);
    assert_eq!(detail.receipts[0].evidence["provider"], preset.provider());
    assert_eq!(
        detail.receipts[0].evidence["connection"],
        json!(connection.id)
    );
    assert_eq!(
        detail.receipts[0].evidence["results"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        detail.receipts[0].evidence["results"][0]["excerpt"],
        "Example only."
    );
    assert!(
        !detail.receipts[0]
            .evidence
            .to_string()
            .contains("fixture-search-key")
    );
    assert_eq!(
        run().await.unwrap(),
        Step::OutcomeReview { task_id: public.id }
    );
    *f.effect.lock().unwrap() = Some(propose("redirect test"));
    let redirected = store
        .submit(&admin, seat, "Check redirect", json!({}), "redirect")
        .await
        .unwrap();
    assert_eq!(
        run().await.unwrap(),
        Step::AwaitingApproval {
            task_id: redirected.id
        }
    );
    let approval = store
        .detail(&admin, redirected.id)
        .await
        .unwrap()
        .review
        .unwrap();
    store
        .approve(&admin, approval.id, &approval.digest)
        .await
        .unwrap();
    assert_eq!(
        run().await.unwrap(),
        Step::Held {
            task_id: redirected.id
        }
    );
    assert_eq!(redirects.load(Ordering::SeqCst), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    use openemployee_store::TaskWait;
    assert_eq!(
        store.detail(&admin, redirected.id).await.unwrap().wait,
        Some(TaskWait::SearchUnavailable)
    );
    for (query, wait) in [
        ("throttle", Some(TaskWait::SearchRateLimited)),
        ("disabled", Some(TaskWait::SearchUnavailable)),
        ("denied", Some(TaskWait::SearchDenied)),
        ("ranged", Some(TaskWait::SearchIncomplete)),
        ("malformed", Some(TaskWait::SearchIncomplete)),
        ("invalid text", Some(TaskWait::SearchIncomplete)),
        ("contradiction", Some(TaskWait::SearchIncomplete)),
        ("filtered", Some(TaskWait::SearchIncomplete)),
        ("missing", Some(TaskWait::SearchIncomplete)),
        ("degraded", Some(TaskWait::SearchIncomplete)),
        ("mismatch", Some(TaskWait::SearchIncomplete)),
        ("duplicate-results", Some(TaskWait::SearchIncomplete)),
        ("duplicate-query", Some(TaskWait::SearchIncomplete)),
        ("duplicate-error", Some(TaskWait::SearchIncomplete)),
        ("duplicate-status", Some(TaskWait::SearchIncomplete)),
        ("duplicate-hit", Some(TaskWait::SearchIncomplete)),
        ("private-echo", Some(TaskWait::SearchIncomplete)),
        ("nine", None),
        ("empty", None),
    ] {
        if !managed && query == "private-echo" {
            continue;
        }
        let before = calls.load(Ordering::SeqCst);
        *f.effect.lock().unwrap() = Some(propose(query));
        let submission = Uuid::new_v4().to_string();
        let task = store
            .submit(&admin, seat, "Search availability", json!({}), &submission)
            .await
            .unwrap();
        let task_id = task.id;
        assert_eq!(run().await.unwrap(), Step::AwaitingApproval { task_id });
        let approval = store.detail(&admin, task_id).await.unwrap().review.unwrap();
        store
            .approve(&admin, approval.id, &approval.digest)
            .await
            .unwrap();
        let step = run().await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), before + 1);
        let detail = store.detail(&admin, task_id).await.unwrap();
        if let Some(expected) = wait {
            assert_eq!(step, Step::Held { task_id }, "{query}");
            assert_eq!(detail.wait, Some(expected), "{query}");
            assert!(detail.receipts.is_empty());
            assert_eq!(run().await.unwrap(), Step::Idle);
            if query == "throttle" {
                store
                    .retry_held(&admin, task_id, detail.task.revision)
                    .await
                    .unwrap();
                assert_eq!(run().await.unwrap(), Step::AwaitingApproval { task_id });
                let replacement = store.detail(&admin, task_id).await.unwrap().review.unwrap();
                assert_ne!(replacement.id, approval.id);
                assert_ne!(replacement.digest, approval.digest);
            }
            assert_eq!(calls.load(Ordering::SeqCst), before + 1);
        } else {
            assert!(matches!(step, Step::Verified { .. }));
            assert_eq!(detail.receipts.len(), 1);
            assert!(detail.receipts[0].public_search);
            let (returned, saved) = if query == "nine" { (9, 8) } else { (0, 0) };
            let row = json!({"url":"https://example.com/example","title":"Public example","excerpt":"Example only."});
            assert_eq!(
                detail.receipts[0].evidence,
                json!({"provider":preset.provider(),"connection":connection.id,
                       "results":vec![row;saved],"filtered":0,"returned":returned})
            );
            assert_eq!(run().await.unwrap(), Step::OutcomeReview { task_id });
        }
    }
    *f.effect.lock().unwrap() = Some(propose("synthetic invoice reconciliation"));
    let another = store
        .submit(
            &admin,
            seat,
            "Lookup after reconfiguration",
            json!({}),
            "changed-policy",
        )
        .await
        .unwrap();
    assert_eq!(
        run().await.unwrap(),
        Step::AwaitingApproval {
            task_id: another.id
        }
    );
    let pending = store
        .detail(&admin, another.id)
        .await
        .unwrap()
        .review
        .unwrap();
    store
        .approve(&admin, pending.id, &pending.digest)
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let Preparation::Dispatch(permit) = store.prepare_live(&lease, pending.id).await.unwrap()
    else {
        panic!("Approved search should have a dispatch permit");
    };
    let observed = Box::pin(runtime.exchange(&store, &lease, &permit, Some(&key))).await;
    assert!(matches!(observed, ProviderResult::Verified { .. }));
    let sent = calls.load(Ordering::SeqCst);
    if managed {
        store
            .revoke(&admin, openemployee_store::Revocable::Binding, binding)
            .await
            .unwrap();
    } else {
        store.set_source_rules(&admin,seat,serde_json::from_value(json!({"expected_revision":1,"rules":[
            {"id":"new-block","source":"egress.web.search","literal":"invoice","mode":"block"}
        ]})).unwrap()).await.unwrap();
    }
    assert!(matches!(
        Box::pin(runtime.exchange(&store, &lease, &permit, Some(&key))).await,
        ProviderResult::NotDispatched
    ));
    assert_eq!(calls.load(Ordering::SeqCst), sent);
    assert_eq!(
        store.finish_live(&lease, *permit, observed).await.unwrap(),
        Step::Held {
            task_id: another.id
        }
    );
    let denied = store.detail(&admin, another.id).await.unwrap();
    assert!(denied.receipts.is_empty());
    assert_eq!(denied.wait, Some(TaskWait::SearchDenied));
    server.abort();
}

fn ambiguous_search_reply(query: &str, managed: bool) -> Option<String> {
    let page = match query {
        "duplicate-results" => r#"{"results":null,"res\u0075lts":[]}"#,
        "duplicate-error" => r#"{"error":true,"error":null,"results":[]}"#,
        "duplicate-status" => r#"{"status":"failed","sta\u0074us":"ok","results":[]}"#,
        "duplicate-hit" => r#"{"results":[{"url":"https://example.com","title":"","ti\u0074le":"Example"}]}"#,
        "duplicate-query" if managed => return Some(r#"{"query":{"original":"other","orig\u0069nal":"duplicate-query"},"web":{"results":[]}}"#.into()),
        "duplicate-query" => r#"{"query":"other","query":"duplicate-query","results":[]}"#,
        _ => return None,
    };
    Some(if managed {
        format!(r#"{{"web":{page}}}"#)
    } else {
        page.into()
    })
}
