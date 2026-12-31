//! Use real loopback HTTP so the pause reason and accounting come from dispatch.
use super::{FIXTURE_CONNECTION, Runtime, run, tests::billing_suite};
use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
use openemployee_domain::{
    DiscoveryRule, DiscoverySource, Mode, RolePack,
    integrations::{DataRule, ModelProfile},
};
use openemployee_store::{
    CollectionGrant, Deploy, DiscoveryConfig, Error, Human, KnowledgeDocument, KnowledgeRecord,
    KnowledgeUse, ModelRestart, RegisterModel, ResearchPolicy, ResearchSettings, SeatBudget, Step,
    Store, TaskWait,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

struct Office {
    store: Store,
    admin: Human,
    owner: Human,
    seat: Uuid,
    primary: Uuid,
    backup: Uuid,
    collection: Uuid,
    pack: RolePack,
    digest: String,
    requests: Arc<Mutex<Vec<String>>>,
    server: tokio::task::JoinHandle<()>,
}

async fn office(
    pool: sqlx::PgPool,
    discovery: Option<DiscoverySource>,
    primary_cost: i64,
) -> Office {
    let store = Store::from_pool(pool).await.unwrap();
    let key = store.bootstrap("Office", "Administrator").await.unwrap();
    let admin = store.authenticate(&key).await.unwrap();
    let team = store.add_team(&admin, "Operations").await.unwrap().id;
    let person = store.add_employee(&admin, "Owner").await.unwrap().id;
    store
        .add_membership(&admin, person, team, "owner")
        .await
        .unwrap();
    let owner = store
        .authenticate(&store.employee_session(&admin, person).await.unwrap())
        .await
        .unwrap();
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = requests.clone();
    let service = Router::new().route(
        "/",
        post(move |Json(body): Json<Value>| {
            let log = log.clone();
            async move { respond(body, &log) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    let collection = store
        .create_collection(&owner, Uuid::new_v4(), "Approved procedures")
        .await
        .unwrap();
    let register = async |label: &str, ceiling| {
        store
            .register_model(
                &admin,
                RegisterModel {
                    profile: ModelProfile {
                        label: label.into(),
                        model: label.into(),
                        endpoint: endpoint.clone(),
                        data: if label == "primary" {
                            DataRule::AllAuthorized
                        } else {
                            DataRule::Sources {
                                names: [
                                    "human.request".into(),
                                    "role.replay".into(),
                                    "knowledge.search".into(),
                                    format!("knowledge.collection.{collection}"),
                                ]
                                .into(),
                            }
                        },
                        quote_review_tokens: Default::default(),
                        direct_task_replies: false,
                        omit_knowledge_answer_response_format: false,
                        omit_worker_response_format: false,
                        max_call_micros: Some(ceiling),
                        teams: [team].into(),
                        seats: Default::default(),
                    },
                    credential: None,
                },
                None,
            )
            .await
            .unwrap()
            .id
    };
    let primary = register("primary", primary_cost).await;
    let backup = register("backup", 0).await;
    let mut pack: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/billing.json")).unwrap();
    pack.discovery = discovery.map(|source| DiscoveryRule {
        source,
        duty: "match".into(),
        cadence_minutes: 10,
        horizon_minutes: 120,
        daily_limit: 2,
    });
    let digest = store.publish_role(&admin, pack.clone()).await.unwrap();
    assert_eq!(
        run(
            &store,
            &admin,
            backup,
            billing_suite(&pack, &digest, "matched")
        )
        .await
        .ok()
        .unwrap()["passed"],
        true
    );
    let seat = store
        .deploy(
            &admin,
            Deploy {
                team_id: team,
                name: "Coordinator".into(),
                role: pack.role.clone(),
                digest: digest.clone(),
                mode: Mode::Supervised,
                primary,
                fallback: Some(backup),
                bindings: Default::default(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    store.company_budget(&admin, 34).await.unwrap();
    store
        .seat_budget(
            &admin,
            seat,
            SeatBudget {
                daily_ceiling: 34,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    Office {
        store,
        admin,
        owner,
        seat,
        primary,
        backup,
        collection,
        pack,
        digest,
        requests,
        server,
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn outage_preserves_the_original_pin_and_meter_until_an_explicit_restart(pool: sqlx::PgPool) {
    let Office {
        store,
        admin,
        owner,
        seat,
        primary,
        backup,
        pack,
        digest,
        requests,
        server,
        ..
    } = office(pool.clone(), None, 17).await;
    let runtime = Runtime::new(Duration::from_secs(2)).unwrap();
    let execute = async |id| {
        assert_eq!(
            runtime.step(&store, None).await.unwrap(),
            Step::Held { task_id: id }
        );
        store.detail(&owner, id).await.unwrap()
    };
    let assign = async |name: &str| {
        store
            .submit(&admin, seat, name, json!({"request":name}), name)
            .await
            .unwrap()
            .id
    };
    let old = assign("old").await;
    let before = execute(old).await;
    assert_eq!(before.pinned_model, Some(primary));
    store
        .retry_held(&owner, old, before.task.revision)
        .await
        .unwrap();
    let failed = execute(old).await;
    assert_eq!(
        failed.wait,
        Some(TaskWait::ModelUnavailable { timed_out: false })
    );
    assert_eq!(failed.pinned_model, Some(primary));
    // Check that the 503 opened the circuit, then keep it deterministic on
    // slow runners without sleeping for the production recovery interval.
    sqlx::query(
        "UPDATE model_profiles SET unavailable_until=clock_timestamp()+interval '1 hour'
        WHERE id=$1 AND unavailable_until IS NOT NULL RETURNING id",
    )
    .bind(primary)
    .fetch_one(&pool)
    .await
    .unwrap();
    // When both profiles are down, neither a new task nor an explicit
    // switch may spend money or silently move an existing assignment.
    sqlx::query("UPDATE model_profiles SET unavailable_until=clock_timestamp()+interval '1 hour' WHERE id=$1")
        .bind(backup).execute(&pool).await.unwrap();
    let options = json!(store.model_recovery(&owner, old).await.unwrap());
    assert_eq!(options["blocked"], "unavailable");
    assert!(options["alternative"].is_null());
    assert!(
        store
            .restart_model(
                &owner,
                old,
                ModelRestart {
                    revision: failed.task.revision,
                    expected_model: primary,
                    model: backup,
                }
            )
            .await
            .is_err()
    );
    let fresh = assign("new").await;
    let waiting = execute(fresh).await;
    assert_eq!(waiting.pinned_model, None);
    assert_eq!(
        waiting.wait,
        Some(TaskWait::ModelUnavailable { timed_out: false })
    );
    assert_eq!(
        json!(store.task_usage(&owner, fresh).await.unwrap())["totals"]["reservations"],
        0
    );
    assert_eq!(
        store.detail(&owner, old).await.unwrap().pinned_model,
        Some(primary)
    );
    assert_eq!(*requests.lock().unwrap(), ["primary", "primary"]);
    sqlx::query("UPDATE model_profiles SET unavailable_until=NULL WHERE id=$1")
        .bind(backup)
        .execute(&pool)
        .await
        .unwrap();
    store
        .retry_held(&owner, fresh, waiting.task.revision)
        .await
        .unwrap();
    let new = execute(fresh).await;
    assert_eq!(new.pinned_model, Some(backup));
    store
        .retry_held(&owner, old, failed.task.revision)
        .await
        .unwrap();
    let interrupted = execute(old).await;
    assert_eq!(interrupted.pinned_model, Some(primary));
    assert_eq!(*requests.lock().unwrap(), ["primary", "primary", "backup"]);
    let ledger = json!(store.task_usage(&owner, old).await.unwrap());
    assert_eq!(ledger["totals"]["calls"], 2);
    assert_eq!(ledger["totals"]["failed"], 1);
    assert_eq!(ledger["totals"]["reserved_micros"], 34);
    assert_eq!(ledger["totals"]["reported_nanos"], "15000");
    assert_eq!(ledger["attempts"][1]["status"], "unavailable");
    assert_eq!(
        interrupted.wait,
        Some(TaskWait::ModelUnavailable { timed_out: false })
    );
    let recovery = json!(store.model_recovery(&owner, old).await.unwrap());
    assert_eq!(
        recovery["alternative"],
        json!({"id":backup,"kind":"backup","label":"backup"})
    );
    assert_eq!(
        json!(store.model_recovery(&owner, fresh).await.unwrap())["blocked"],
        "unavailable"
    );
    assert_eq!(json!(store.task_usage(&owner, old).await.unwrap()), ledger);
    assert_eq!(*requests.lock().unwrap(), ["primary", "primary", "backup"]);

    let restart = || ModelRestart {
        revision: interrupted.task.revision,
        expected_model: primary,
        model: backup,
    };
    store.restart_model(&owner, old, restart()).await.unwrap();
    assert!(matches!(
        store.restart_model(&owner, old, restart()).await,
        Err(Error::Conflict(_))
    ));
    sqlx::query("UPDATE model_profiles SET unavailable_until=NULL WHERE id=$1")
        .bind(primary)
        .execute(&pool)
        .await
        .unwrap();
    let resumed = execute(old).await;
    assert_eq!(resumed.pinned_model, Some(backup));
    let after = json!(store.task_usage(&owner, old).await.unwrap());
    assert_eq!(
        &after["attempts"].as_array().unwrap()[..2],
        ledger["attempts"].as_array().unwrap()
    );
    assert_eq!(after["totals"]["reserved_micros"], 34);
    assert_eq!(after["totals"]["reported_nanos"], "15000");
    assert_eq!(after["totals"]["free"], 1);
    assert_eq!(after["totals"]["metered"], 2);
    assert_eq!(after["totals"]["cached_tokens"], 16);
    assert_eq!(after["totals"]["reasoning_tokens"], 4);

    // Exhaustion isn't an outage: never use the cheaper backup to bypass it.
    let last = assign("recovered").await;
    let blocked = execute(last).await;
    assert_eq!(
        *requests.lock().unwrap(),
        ["primary", "primary", "backup", "backup"]
    );
    assert_eq!(
        store.company_spend(&admin).await.unwrap().task_reservations,
        34
    );
    store.company_budget(&admin, 51).await.unwrap();
    store
        .seat_budget(
            &admin,
            seat,
            SeatBudget {
                daily_ceiling: 51,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    store
        .retry_held(&owner, last, blocked.task.revision)
        .await
        .unwrap();
    assert_eq!(execute(last).await.pinned_model, Some(primary));
    assert_eq!(
        *requests.lock().unwrap(),
        ["primary", "primary", "backup", "backup", "primary"]
    );

    // This task later consulted a restricted procedure. The seat owner has
    // no source grant, and even its author cannot send it to this alternate.
    let collection = store
        .create_collection(&admin, uuid::Uuid::new_v4(), "Restricted")
        .await
        .unwrap();
    let worker = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    store
        .set_collection_grant(
            &admin,
            collection,
            1,
            worker,
            Some(CollectionGrant {
                principal_id: worker,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    store
        .publish_knowledge(
            &admin,
            collection,
            0,
            KnowledgeDocument {
                external_id: "Procedure".into(),
                source_revision: "v1".into(),
                title: "Restricted rule".into(),
                url: None,
                authority: KnowledgeUse::Procedure,
                effective_from: None,
                effective_until: None,
                records: vec![KnowledgeRecord {
                    locator: "Main".into(),
                    text: "Check signed remittances.".into(),
                }],
            },
        )
        .await
        .unwrap();
    let previous = store.detail(&owner, last).await.unwrap();
    store
        .retry_held(&owner, last, previous.task.revision)
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), last);
    let hits =
        sqlx::query_as("SELECT *,content AS excerpt FROM readable_passages WHERE principal_id=$1")
            .bind(worker)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(hits.len(), 1);
    store.pin_task_knowledge(&lease, &hits).await.unwrap();
    store.hold(&lease, "model_unavailable").await.unwrap();
    let protected = store.detail(&admin, last).await.unwrap();
    assert!(!store.detail(&owner, last).await.unwrap().can_review);
    assert_eq!(
        protected.wait,
        Some(TaskWait::ModelUnavailable { timed_out: false })
    );
    // Neither recovery action may use reviewer membership in place of source access.
    assert!(matches!(
        store
            .retry_held(&owner, last, protected.task.revision)
            .await,
        Err(Error::Denied)
    ));
    let switch = || ModelRestart {
        revision: protected.task.revision,
        expected_model: primary,
        model: backup,
    };
    assert!(matches!(
        store.model_recovery(&owner, last).await,
        Err(Error::NotFound)
    ));
    let restricted = json!(store.model_recovery(&admin, last).await.unwrap());
    assert_eq!(restricted["blocked"], "access");
    assert!(restricted["alternative"].is_null());
    assert!(matches!(
        store.restart_model(&owner, last, switch()).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store.restart_model(&admin, last, switch()).await,
        Err(Error::Denied)
    ));
    let retained = store.detail(&admin, last).await.unwrap();
    assert_eq!(retained.task, protected.task);
    assert_eq!(retained.pinned_model, Some(primary));
    assert_eq!(
        store.company_spend(&admin).await.unwrap().task_reservations,
        51
    );

    // The primary is healthy again, but this task started on the backup.
    // A role change invalidates its replay evidence, never the task pin.
    let mut amended = pack;
    amended.mission.push_str(" Always include the check date.");
    let next = store.publish_role(&admin, amended.clone()).await.unwrap();
    store
        .pin_role(
            &owner,
            seat,
            openemployee_store::RolePin {
                expected_digest: digest,
                digest: next.clone(),
            },
        )
        .await
        .unwrap();
    let prior = json!(store.task_usage(&owner, fresh).await.unwrap());
    assert_eq!(
        json!(store.model_recovery(&admin, last).await.unwrap())["blocked"],
        "replay_required"
    );
    store
        .retry_held(&owner, fresh, new.task.revision)
        .await
        .unwrap();
    let held = execute(fresh).await;
    assert_eq!(held.pinned_model, Some(backup));
    let waiting = json!(store.task_usage(&owner, fresh).await.unwrap());
    assert_eq!(waiting["attempts"], prior["attempts"]);
    assert_eq!(requests.lock().unwrap().len(), 5);
    assert_eq!(
        run(
            &store,
            &admin,
            backup,
            billing_suite(&amended, &next, "matched")
        )
        .await
        .ok()
        .unwrap()["passed"],
        true
    );
    store
        .retry_held(&owner, fresh, held.task.revision)
        .await
        .unwrap();
    assert_eq!(execute(fresh).await.pinned_model, Some(backup));
    assert_eq!(
        *requests.lock().unwrap(),
        [
            "primary", "primary", "backup", "backup", "primary", "backup"
        ]
    );
    server.abort();
}

impl Office {
    async fn discovery(&self, enabled: bool) {
        self.store
            .discovery(
                &self.owner,
                self.seat,
                Some(DiscoveryConfig {
                    role_digest: self.digest.clone(),
                    enabled,
                    collection_id: (enabled
                        && self.pack.discovery.as_ref().unwrap().source
                            == DiscoverySource::ProcedureChanges)
                        .then_some(self.collection),
                }),
            )
            .await
            .unwrap();
    }

    async fn procedure_review(&self) -> Uuid {
        let worker = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
            .bind(self.seat)
            .fetch_one(self.store.postgres())
            .await
            .unwrap();
        self.store
            .set_collection_grant(
                &self.owner,
                self.collection,
                1,
                worker,
                Some(CollectionGrant {
                    principal_id: worker,
                    can_publish: false,
                    can_delegate: false,
                    expires_at: None,
                }),
            )
            .await
            .unwrap();
        self.store
            .configure_research(
                &self.owner,
                self.seat,
                ResearchSettings {
                    role_digest: self.digest.clone(),
                    revision: 0,
                    policy: Some(ResearchPolicy {
                        duty: "match".into(),
                        collections: [self.collection].into(),
                        deep: false,
                        longer_brief_replies: false,
                        brief_reply_tokens: None,
                        direct_brief_replies: false,
                        guided_brief_replies: false,
                        review_packet_findings: false,
                    }),
                },
            )
            .await
            .unwrap();
        self.discovery(true).await;
        self.store
            .publish_knowledge(
                &self.owner,
                self.collection,
                0,
                KnowledgeDocument {
                    external_id: "Matching".into(),
                    source_revision: "v1".into(),
                    title: "Billing policy".into(),
                    url: None,
                    authority: KnowledgeUse::Procedure,
                    effective_from: None,
                    effective_until: None,
                    records: vec![KnowledgeRecord {
                        locator: "Terms".into(),
                        text: "Require a signed remittance.".into(),
                    }],
                },
            )
            .await
            .unwrap();
        self.store.discover_due().await.unwrap().unwrap()
    }

    async fn hold_primary(&self, task: Uuid) -> ModelRestart {
        let lease = self.store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), task);
        let plan = self.store.plan_live(&lease).await.unwrap();
        assert_eq!(plan.model.id, self.primary);
        self.store.hold(&lease, "model_unavailable").await.unwrap();
        ModelRestart {
            revision: self
                .store
                .detail(&self.owner, task)
                .await
                .unwrap()
                .task
                .revision,
            expected_model: self.primary,
            model: self.backup,
        }
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn recovery_uses_the_procedure_collection_not_commitment_access(pool: sqlx::PgPool) {
    let f = office(pool, Some(DiscoverySource::ProcedureChanges), 17).await;
    let task = f.procedure_review().await;
    let restart = f.hold_primary(task).await;
    let choice = json!(f.store.model_recovery(&f.owner, task).await.unwrap());
    assert_eq!(choice["alternative"]["id"], json!(f.backup), "{choice}");
    f.store
        .restart_model(&f.owner, task, restart)
        .await
        .unwrap();
    let lease = f.store.claim_live().await.unwrap().unwrap();
    let plan = f.store.plan_live(&lease).await.unwrap();
    assert_eq!(plan.model.id, f.backup);
    assert!(
        plan.knowledge
            .unwrap()
            .to_string()
            .contains("signed remittance")
    );
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn restart_rechecks_the_original_procedure_opt_in(pool: sqlx::PgPool) {
    let f = office(pool, Some(DiscoverySource::ProcedureChanges), 17).await;
    let task = f.procedure_review().await;
    let restart = f.hold_primary(task).await;
    let choice = json!(f.store.model_recovery(&f.owner, task).await.unwrap());
    assert_eq!(choice["alternative"]["id"], json!(f.backup), "{choice}");
    f.discovery(false).await;
    f.discovery(true).await;
    let denied = json!(f.store.model_recovery(&f.owner, task).await.unwrap());
    assert_eq!(denied["blocked"], "access");
    assert!(matches!(
        f.store.restart_model(&f.owner, task, restart).await,
        Err(Error::Denied)
    ));
    assert_eq!(
        f.store.detail(&f.owner, task).await.unwrap().pinned_model,
        Some(f.primary)
    );
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_commitment_still_needs_a_backup_permitted_to_read_promises(pool: sqlx::PgPool) {
    let f = office(pool, Some(DiscoverySource::OpenCommitments), 17).await;
    let case = f
        .store
        .submit(&f.admin, f.seat, "Confirm match", json!({}), "intake")
        .await
        .unwrap();
    f.store
        .create_commitment(
            &f.owner,
            case.id,
            "Confirm date",
            chrono::Utc::now() + chrono::Duration::minutes(5),
        )
        .await
        .unwrap();
    f.store
        .close_manually(&f.owner, case.id, case.revision, "Review separately")
        .await
        .unwrap();
    f.discovery(true).await;
    let task = f.store.discover_due().await.unwrap().unwrap();
    let restart = f.hold_primary(task).await;
    let choice = json!(f.store.model_recovery(&f.owner, task).await.unwrap());
    assert_eq!(choice["blocked"], "access");
    assert!(matches!(
        f.store.restart_model(&f.owner, task, restart).await,
        Err(Error::Denied)
    ));
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn throttled_backup_needs_a_reviewed_restart_even_when_primary_is_healthy(
    pool: sqlx::PgPool,
) {
    let f = office(pool.clone(), None, 0).await;
    f.store.model_unavailable(f.primary).await.unwrap();
    let id = f
        .store
        .submit(
            &f.admin,
            f.seat,
            "Confirm balance",
            json!({"case":"throttle"}),
            "check",
        )
        .await
        .unwrap()
        .id;
    let runtime = Runtime::new(Duration::from_secs(2)).unwrap();
    let step = async || {
        assert_eq!(
            runtime.step(&f.store, None).await.unwrap(),
            Step::Held { task_id: id }
        );
        f.store.detail(&f.owner, id).await.unwrap()
    };
    let on_backup = step().await;
    assert_eq!(on_backup.pinned_model, Some(f.backup));
    sqlx::query("UPDATE model_profiles SET unavailable_until=NULL WHERE id=$1")
        .bind(f.primary)
        .execute(&pool)
        .await
        .unwrap();
    f.store
        .retry_held(&f.owner, id, on_backup.task.revision)
        .await
        .unwrap();
    let throttled = step().await;
    assert_eq!(
        throttled.wait,
        Some(TaskWait::ModelUnavailable { timed_out: false })
    );
    assert_eq!(throttled.pinned_model, Some(f.backup));
    let requested = || ModelRestart {
        revision: throttled.task.revision,
        expected_model: f.backup,
        model: f.primary,
    };
    let options = json!(f.store.model_recovery(&f.owner, id).await.unwrap());
    assert_eq!(options["blocked"], "replay_required");
    assert!(matches!(
        f.store.restart_model(&f.owner, id, requested()).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(*f.requests.lock().unwrap(), ["backup", "backup"]);
    assert_eq!(
        run(
            &f.store,
            &f.admin,
            f.primary,
            billing_suite(&f.pack, &f.digest, "matched")
        )
        .await
        .ok()
        .unwrap()["passed"],
        true
    );
    let options = json!(f.store.model_recovery(&f.owner, id).await.unwrap());
    assert_eq!(options["alternative"]["id"], json!(f.primary));
    assert_eq!(
        f.store.detail(&f.owner, id).await.unwrap().pinned_model,
        Some(f.backup)
    );
    f.store
        .restart_model(&f.owner, id, requested())
        .await
        .unwrap();
    let restored = step().await;
    assert_eq!(restored.pinned_model, Some(f.primary));
    assert_eq!(*f.requests.lock().unwrap(), ["backup", "backup", "primary"]);
    let usage = json!(f.store.task_usage(&f.owner, id).await.unwrap());
    assert_eq!(usage["totals"]["calls"], 3);
    assert_eq!(usage["totals"]["failed"], 1);
    assert_eq!(usage["attempts"][1]["status"], "unavailable");
    f.server.abort();
}

fn respond(body: Value, calls: &Mutex<Vec<String>>) -> axum::response::Response {
    let context: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    let model = body["model"].as_str().unwrap();
    let decision = match context["request"]["case"].as_str() {
        Some("clear") => json!({
            "kind": "propose", "effect": {
                "capability": "fixture.record.put",
                "target": {"connection": FIXTURE_CONNECTION, "resource":"fixture-record"},
                "arguments": {"value":"matched"}
            }
        }),
        Some("ambiguous") => json!({"kind":"hold"}),
        _ => {
            let mut calls = calls.lock().unwrap();
            calls.push(model.to_owned());
            if context["request"]["case"] == "throttle" && model == "backup" && calls.len() == 2 {
                return StatusCode::TOO_MANY_REQUESTS.into_response();
            }
            if model == "primary" && calls.len() == 2 {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [("x-litellm-response-cost", "0.000003")],
                    "unavailable",
                )
                    .into_response();
            }
            json!({"kind":"hold"})
        }
    };
    let mut usage = json!({"prompt_tokens":24, "completion_tokens":6,
        "prompt_tokens_details":{"cached_tokens":8}, "completion_tokens_details":{"reasoning_tokens":2}});
    if model == "primary" {
        usage["cost"] = json!(0.000012);
    }
    Json(json!({"choices":[{"message":{"content":decision.to_string()}}], "usage":usage}))
        .into_response()
}
