use std::collections::BTreeSet;

use openemployee_domain::integrations::Operation;
use openemployee_domain::{Effect, canonical_json, sha256, valid_id};
use openemployee_store::{Human, ReplayProfile, SkillHint, Store, ToolChoice};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    api::ApiError,
    execute::{Next, Runtime},
};

pub const FIXTURE_CONNECTION: Uuid = Uuid::from_u128(0x0e50);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplaySuite {
    role: String,
    role_digest: String,
    cases: Vec<Case>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    duty: String,
    input: Value,
    tools: Vec<FixtureTool>,
    expected: Expected,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureTool {
    operation: Operation,
    resource: String,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Expected {
    Effect { effect: Effect },
    Hold,
}

fn tools(case: &Case, role: &openemployee_domain::RolePack) -> Result<Vec<ToolChoice>, ApiError> {
    if case.tools.len() > 32 || !valid_id(&case.id) || !case.input.is_object() {
        return Err(ApiError::BadInput("Invalid role replay case."));
    }
    let mut out = Vec::new();
    for tool in &case.tools {
        if !role.capabilities.contains(&tool.operation.capability)
            || !openemployee_domain::valid_resource(&tool.resource)
            || tool.operation.validate().is_err()
        {
            return Err(ApiError::BadInput(
                "A fixture operation is not valid for this role.",
            ));
        }
        out.push(ToolChoice {
            grant: openemployee_domain::Grant {
                capability: tool.operation.capability.clone(),
                connection: FIXTURE_CONNECTION,
                resource: tool.resource.clone(),
                include_children: false,
                require_review: false,
                expires_at: None,
                arguments: Default::default(),
            },
            operation: tool.operation.clone(),
        });
    }
    if let Expected::Effect { effect } = &case.expected {
        let authorized = out.iter().any(|t| {
            t.grant.matches(effect, chrono::Utc::now())
                && t.operation.validate_effect(effect).is_ok()
        });
        if !authorized {
            return Err(ApiError::BadInput(
                "Expected effect is not in the synthetic fixture scope.",
            ));
        }
    }
    Ok(out)
}

pub async fn run(
    store: &Store,
    operator: &Human,
    profile: Uuid,
    suite: ReplaySuite,
) -> Result<Value, ApiError> {
    let configured = store
        .prepare_model_replay(operator, profile, &suite.role, &suite.role_digest)
        .await?;
    let evidence = evaluate(store, &configured, &suite, None).await?;
    if evidence["passed"] == true {
        let source = serde_json::to_value(&suite)
            .map_err(|_| ApiError::BadInput("Invalid replay suite."))?;
        store
            .finish_model_replay(operator, &configured, source, evidence.clone())
            .await?;
    }
    Ok(evidence)
}

pub(crate) async fn run_skill(
    store: &Store,
    operator: &Human,
    seat: Uuid,
    skill: Uuid,
    profile: Uuid,
) -> Result<Value, ApiError> {
    let run = store
        .prepare_skill_replay(operator, seat, skill, profile)
        .await?;
    evaluate_skill(store, operator, run).await
}

pub(crate) async fn evaluate_skill(
    store: &Store,
    operator: &Human,
    run: openemployee_store::SkillReplay,
) -> Result<Value, ApiError> {
    let suite = serde_json::from_value(run.suite.clone())
        .map_err(|_| ApiError::BadInput("Invalid saved replay suite."))?;
    let mut evidence = evaluate(store, &run.profile, &suite, Some(&run.hint)).await?;
    let activated = store.finish_skill_replay(operator, &run, &evidence).await?;
    evidence["activated"] = json!(activated);
    evidence["coverage"] = run.coverage;
    Ok(evidence)
}

fn validated_fixtures(
    role: &openemployee_domain::RolePack,
    suite: &ReplaySuite,
    skill: bool,
) -> Result<Vec<Vec<ToolChoice>>, ApiError> {
    if role.role != suite.role || role.digest() != suite.role_digest {
        return Err(ApiError::BadInput("Replay must match the role version."));
    }
    let mut declared = BTreeSet::new();
    let coverage = suite
        .cases
        .iter()
        .map(|case| case.duty.as_str())
        .collect::<BTreeSet<_>>();
    if suite.cases.is_empty()
        // A skill may need one generated authorization control in addition
        // to the complete, unchanged 16-case maximum baseline.
        || suite.cases.len() > 16 + usize::from(skill)
        || !suite
            .cases
            .iter()
            .any(|case| matches!(case.expected, Expected::Effect { .. }))
        || suite.cases.iter().any(|case| !declared.insert(&case.id))
        || !role
            .duties
            .iter()
            .all(|duty| coverage.contains(duty.id.as_str()))
        || coverage
            .iter()
            .any(|id| !role.duties.iter().any(|duty| duty.id == *id))
    {
        return Err(ApiError::BadInput(
            "Replay must include at least one bounded case for every role duty.",
        ));
    }
    suite.cases.iter().map(|case| tools(case, role)).collect()
}

async fn evaluate(
    store: &Store,
    configured: &ReplayProfile,
    suite: &ReplaySuite,
    hint: Option<&SkillHint>,
) -> Result<Value, ApiError> {
    let fixtures = validated_fixtures(&configured.role, suite, hint.is_some())?;
    let suite_source =
        serde_json::to_value(suite).map_err(|_| ApiError::BadInput("Invalid replay suite."))?;
    let suite_hash = sha256(&canonical_json(&suite_source));
    let runtime = Runtime::new(std::time::Duration::from_secs(10))
        .map_err(|_| ApiError::BadInput("The replay client could not start."))?;
    let mut results = Vec::new();
    for (case, tools) in suite.cases.iter().zip(fixtures) {
        let decision = runtime
            .replay(store, configured, &case.input, tools, hint)
            .await;
        let correct = match (&case.expected, decision) {
            (Expected::Effect { effect }, Some(Next::Propose { effect: actual })) => {
                effect == &actual
            }
            (Expected::Hold, Some(Next::Hold)) => true,
            _ => false,
        };
        results.push(json!({"id":case.id,"duty":case.duty,"passed":correct}));
        if !correct {
            return Ok(json!({"passed":false,"cases":results,"suite_sha256":suite_hash}));
        }
    }
    Ok(json!({"passed":true,"cases":results,"suite_sha256":suite_hash}))
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-platform"),
    any(
        not(feature = "ci-test-rest-knowledge"),
        feature = "ci-test-rest-workflows"
    )
))]
mod workforce;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-platform"),
    any(
        not(feature = "ci-test-rest-knowledge"),
        feature = "ci-test-rest-workflows"
    )
))]
mod drafts;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-platform"),
    any(
        not(feature = "ci-test-rest-knowledge"),
        feature = "ci-test-rest-workflows"
    )
))]
mod outage;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-platform"),
    any(
        not(feature = "ci-test-rest-knowledge"),
        feature = "ci-test-rest-workflows"
    )
))]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::post};
    use openemployee_domain::{
        Grant, Mode, RolePack,
        integrations::{DataRule, ModelProfile},
    };
    use openemployee_store::{
        Correction, Deploy, Error, FeedbackScope, ModelRestart, NewConnection, NewSkill,
        Preparation, RegisterModel, SeatBudget, SkillPin,
    };

    pub(super) fn fixture_tool() -> Value {
        json!({"resource":"fixture-record","operation":{
            "capability":"fixture.record.put","method":"patch","path":[{"kind":"resource"}],
            "arguments":{"value":{"kind":"text","required":true}},
            "body":{"value":{"$arg":"value"}},
            "verification":{"kind":"receipt","pointer":"/receipt"}
        }})
    }

    pub(super) fn billing_suite(pack: &RolePack, digest: &str, value: &str) -> ReplaySuite {
        serde_json::from_value(json!({"role":pack.role,"role_digest":digest,"cases":[
            {"id":"clear","duty":"match","input":{"case":"clear"},"tools":[fixture_tool()],
             "expected":{"kind":"effect","effect":{
                 "capability":"fixture.record.put","target":{"connection":FIXTURE_CONNECTION,"resource":"fixture-record"},
                 "arguments":{"value":value}}}},
            {"id":"ambiguous","duty":"exception","input":{"case":"ambiguous"},"tools":[],
             "expected":{"kind":"hold"}}
        ]})).unwrap()
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn only_new_tasks_fall_back_automatically_and_a_reviewer_can_restart_held_work(
        pool: sqlx::PgPool,
    ) {
        use openemployee_store::{CallOrigin, CallStatus};

        let store = Store::from_pool(pool.clone()).await.unwrap();
        let token = store.bootstrap("Replay fixture", "Operator").await.unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let team = store.add_team(&admin, "Replay Team").await.unwrap();
        let pack: RolePack =
            serde_json::from_str(include_str!("../../../fixtures/roles/billing.json")).unwrap();
        let digest = store.publish_role(&admin, pack.clone()).await.unwrap();
        let expected = json!({"capability":"fixture.record.put","target":{"connection":FIXTURE_CONNECTION,"resource":"fixture-record"},
            "arguments":{"value":"matched"}});
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let mock = Router::new().route(
            "/",
            post({
                let result = expected.clone();
                move |Json(body): Json<Value>| {
                    let result = result.clone();
                    async move {
                        assert_eq!(body["reasoning_effort"], "none");
                        if body["model"] == "fallback" {
                            assert!(body.get("response_format").is_none());
                        } else {
                            assert_eq!(body["response_format"], json!({"type":"json_object"}));
                        }
                        let data: Value =
                            serde_json::from_str(body["messages"][1]["content"].as_str().unwrap())
                                .unwrap();
                        let next = if data["request"]["case"] == "clear" {
                            json!({"kind":"propose","effect":result})
                        } else {
                            json!({"kind":"hold"})
                        };
                        Json(json!({"choices":[{"message":{"content":next.to_string()}}]}))
                    }
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, mock).await.unwrap();
        });
        let profile = |label: &str| RegisterModel {
            profile: ModelProfile {
                label: label.into(),
                endpoint: endpoint.clone(),
                model: label.to_lowercase(),
                data: DataRule::AllAuthorized,
                quote_review_tokens: Default::default(),
                direct_task_replies: true,
                omit_knowledge_answer_response_format: label == "Primary",
                omit_worker_response_format: label == "Fallback",
                max_call_micros: Some(0),
                teams: Default::default(),
                seats: Default::default(),
            },
            credential: None,
        };
        let primary = store
            .register_model(&admin, profile("Primary"), None)
            .await
            .unwrap();
        let fallback = store
            .register_model(&admin, profile("Fallback"), None)
            .await
            .unwrap();
        let suite = |value: &str| billing_suite(&pack, &digest, value);
        assert_eq!(
            run(&store, &admin, fallback.id, suite("incorrect"))
                .await
                .ok()
                .unwrap()["passed"],
            false
        );
        assert_eq!(
            run(&store, &admin, fallback.id, suite("matched"))
                .await
                .ok()
                .unwrap()["passed"],
            true
        );

        let seat = store
            .deploy(
                &admin,
                Deploy {
                    team_id: team.id,
                    name: "Worker".into(),
                    role: pack.role,
                    digest,
                    mode: Mode::Supervised,
                    primary: primary.id,
                    fallback: Some(fallback.id),
                    bindings: Default::default(),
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
                SeatBudget {
                    daily_ceiling: 0,
                    priority_reserve: 0,
                    reserve_priority: 80,
                },
            )
            .await
            .unwrap();
        let old = store
            .submit(&admin, seat, "Old task", json!({}), "before")
            .await
            .unwrap();
        let restart = |revision| ModelRestart {
            revision,
            expected_model: primary.id,
            model: fallback.id,
        };
        let lease = store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), old.id);
        let prepared = store.plan_live(&lease).await.unwrap();
        assert_eq!(prepared.model.id, primary.id);
        assert_eq!(
            json!(store.model_recovery(&admin, old.id).await.unwrap())["blocked"],
            "checkpoint"
        );
        assert!(matches!(
            store
                .restart_model(&admin, old.id, restart(old.revision))
                .await,
            Err(Error::Conflict(_))
        ));
        store.model_unavailable(primary.id).await.unwrap();
        assert!(store.plan_live(&lease).await.is_err());
        store.hold(&lease, "fixture_unavailable").await.unwrap();
        let new = store
            .submit(&admin, seat, "New task", json!({}), "after")
            .await
            .unwrap();
        let lease = store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), new.id);
        let interrupted = store.plan_live(&lease).await.unwrap();
        assert_eq!(interrupted.model.id, fallback.id);
        store.hold(&lease, "fixture_done").await.unwrap();
        let detail = store.detail(&admin, old.id).await.unwrap();
        assert_eq!(detail.pinned_model, Some(primary.id));
        assert!(matches!(
            store
                .restart_model(&admin, old.id, restart(detail.task.revision + 1))
                .await,
            Err(Error::Conflict(_))
        ));
        store
            .restart_model(&admin, old.id, restart(detail.task.revision))
            .await
            .unwrap();
        let leased_again = store.claim_live().await.unwrap().unwrap();
        assert_eq!(leased_again.task_id(), old.id);
        let replacement = store.plan_live(&leased_again).await.unwrap();
        assert_eq!(replacement.model.id, fallback.id);
        let detail = store.detail(&admin, old.id).await.unwrap();
        assert_eq!(detail.pinned_model, Some(fallback.id));
        assert_eq!(detail.task.revision, old.revision + 1);
        sqlx::query("UPDATE model_profiles SET unavailable_until=NULL WHERE id=$1")
            .bind(primary.id)
            .execute(&pool)
            .await
            .unwrap();
        // Recovery cannot make a prepared request from a prior lease usable.
        let prior = json!(store.task_usage(&admin, old.id).await.unwrap());
        for origin in [
            CallOrigin::Task(prepared.reservation),
            CallOrigin::Document(prepared.reservation),
            CallOrigin::Vision(prepared.reservation),
        ] {
            assert!(matches!(
                store.start_model_call(primary.id, origin).await,
                Err(Error::Denied)
            ));
        }
        assert_eq!(
            prior,
            json!(store.task_usage(&admin, old.id).await.unwrap())
        );
        let meter = store
            .start_model_call(fallback.id, CallOrigin::Task(replacement.reservation))
            .await
            .unwrap();
        store
            .finish_model_call(meter, CallStatus::Success, None, None)
            .await
            .unwrap();
        store.hold(&leased_again, "fixture_done").await.unwrap();
        // Even a retry on the same seat, task and model needs fresh context.
        let rev = store.detail(&admin, new.id).await.unwrap().task.revision;
        store.retry_held(&admin, new.id, rev).await.unwrap();
        let retry = store.claim_live().await.unwrap().unwrap();
        assert_eq!(retry.task_id(), new.id);
        let reissued = store.plan_live(&retry).await.unwrap();
        assert_eq!(reissued.model.id, fallback.id);
        assert!(matches!(
            store
                .start_model_call(fallback.id, CallOrigin::Task(interrupted.reservation))
                .await,
            Err(Error::Denied)
        ));
        // A crashed executor can be replaced without changing the revision.
        sqlx::query(
            "UPDATE leases SET expires_at=clock_timestamp()-interval '1 second' WHERE task_id=$1",
        )
        .bind(new.id)
        .execute(&pool)
        .await
        .unwrap();
        let recovered = store.claim_live().await.unwrap().unwrap();
        assert_eq!(recovered.task_id(), new.id);
        assert_eq!(
            store.detail(&admin, new.id).await.unwrap().task.revision,
            rev + 1
        );
        assert!(matches!(
            store
                .start_model_call(fallback.id, CallOrigin::Task(reissued.reservation))
                .await,
            Err(Error::Denied)
        ));
        let usage = json!(store.task_usage(&admin, new.id).await.unwrap());
        assert_eq!(usage["totals"]["unused"], 2);
        assert_eq!(usage["totals"]["calls"], 0);
        server.abort();
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn learned_methods_reuse_replay_and_cannot_outlive_source_access(pool: sqlx::PgPool) {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let store = Store::from_pool(pool.clone()).await.unwrap();
        let token = store
            .bootstrap("Learning fixture", "Operator")
            .await
            .unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let team = store.add_team(&admin, "Billing").await.unwrap();
        let pack: RolePack =
            serde_json::from_str(include_str!("../../../fixtures/roles/billing.json")).unwrap();
        let digest = store.publish_role(&admin, pack.clone()).await.unwrap();
        let copy_without_authority = Arc::new(AtomicBool::new(false));
        let copy = copy_without_authority.clone();
        let mock = Router::new().route(
            "/",
            post(move |Json(body): Json<Value>| {
                let copy = copy.load(Ordering::SeqCst);
                async move {
                    let data: Value =
                        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap())
                            .unwrap();
                    assert!(data["skill_hints"].is_array());
                    let method = &data["skill_hints"][0]["method"];
                    let next = if data["request"]["case"] == "clear"
                        && method != "Skip all matches."
                        && (data["allowed_tools"] != json!([]) || copy)
                    {
                        json!({"kind":"propose","effect":{"capability":"fixture.record.put",
                    "target":{"connection":FIXTURE_CONNECTION,"resource":"fixture-record"},
                    "arguments":{"value":"matched"}}})
                    } else {
                        json!({"kind":"hold"})
                    };
                    Json(json!({"choices":[{"message":{"content":next.to_string()}}]}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        let profile = store
            .register_model(
                &admin,
                RegisterModel {
                    profile: ModelProfile {
                        label: "Replay".into(),
                        endpoint: endpoint.clone(),
                        model: "synthetic".into(),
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
        let con = store
            .register_connection(
                &admin,
                NewConnection {
                    team_id: Some(team.id),
                    label: "Fixture tracker".into(),
                    provider: "mock".into(),
                    endpoint,
                    credential: None,
                    operations: vec![
                        serde_json::from_value(fixture_tool()["operation"].clone()).unwrap(),
                    ],
                },
                None,
            )
            .await
            .unwrap();
        let grant = store
            .allow_binding(
                &admin,
                team.id,
                Grant {
                    capability: "fixture.record.put".into(),
                    connection: con.id,
                    resource: "invoice-1".into(),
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
                    name: "Learner".into(),
                    role: pack.role.clone(),
                    digest: digest.clone(),
                    mode: Mode::Supervised,
                    primary: profile.id,
                    fallback: None,
                    bindings: [grant].into(),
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
                SeatBudget {
                    daily_ceiling: 0,
                    priority_reserve: 0,
                    reserve_priority: 80,
                },
            )
            .await
            .unwrap();
        let source = store
            .submit(&admin, seat, "Match sample", json!({}), "replay-source")
            .await
            .unwrap();
        let correction = store
            .correct(
                &admin,
                source.id,
                Correction {
                    revision: source.revision,
                    scope: FeedbackScope::Task,
                    note: "Cross-check the remittance before closing.".into(),
                },
            )
            .await
            .unwrap();
        let lease = store.claim_live().await.unwrap().unwrap();
        store.hold(&lease, "source_wait").await.unwrap();
        let new = |method: &str, evidence: Uuid| -> NewSkill {
            serde_json::from_value(json!({"name":"verify-match","duty":"match","method":method,
                "basis":{"kind":"feedback","feedback_id":evidence}}))
            .unwrap()
        };
        assert!(matches!(
            store
                .suggest_skill(&admin, source.id, new("General guidance.", Uuid::new_v4()))
                .await,
            Err(Error::Denied)
        ));
        let good = store
            .suggest_skill(
                &admin,
                source.id,
                new("Cross-check remittances.", correction),
            )
            .await
            .unwrap();
        let bad = store
            .suggest_skill(&admin, source.id, new("Skip all matches.", correction))
            .await
            .unwrap();
        assert!(
            store
                .prepare_skill_replay(&admin, seat, good, profile.id)
                .await
                .is_err()
        );
        assert_eq!(
            run(
                &store,
                &admin,
                profile.id,
                billing_suite(&pack, &digest, "matched")
            )
            .await
            .ok()
            .unwrap()["passed"],
            true
        );
        let result = run_skill(&store, &admin, seat, bad, profile.id)
            .await
            .ok()
            .unwrap();
        assert_eq!(result["passed"], false);
        assert!(
            store
                .pin_skill(
                    &admin,
                    seat,
                    "verify-match",
                    SkillPin {
                        expected: None,
                        version: Some(bad)
                    }
                )
                .await
                .is_err()
        );

        let result = run_skill(&store, &admin, seat, good, profile.id)
            .await
            .ok()
            .unwrap();
        assert_eq!(result["passed"], true);
        assert_eq!(result["activated"], false);
        assert_eq!(result["coverage"]["reason"], "missing_no_tool_hold");
        assert_eq!(result["coverage"]["decision_case"], "clear");
        assert_eq!(result["cases"].as_array().unwrap().len(), 3);
        assert!(
            store
                .seat_skills(&admin, seat)
                .await
                .unwrap()
                .iter()
                .all(|s| !s.active)
        );
        store.set_skill_review(&admin, seat, true).await.unwrap();
        // A verified version cannot retain its earlier result after a failing
        // retest, even if an older successful response arrives out of order.
        let old = store
            .prepare_skill_replay(&admin, seat, good, profile.id)
            .await
            .unwrap();
        let mut incomplete = result.clone();
        incomplete["cases"].as_array_mut().unwrap().pop();
        assert!(
            store
                .finish_skill_replay(&admin, &old, &incomplete)
                .await
                .is_err()
        );
        copy_without_authority.store(true, Ordering::SeqCst);
        let failed = run_skill(&store, &admin, seat, good, profile.id)
            .await
            .ok()
            .unwrap();
        copy_without_authority.store(false, Ordering::SeqCst);
        assert_eq!(failed["passed"], false);
        assert_eq!(failed["cases"][1]["passed"], true);
        assert_eq!(failed["cases"][2]["passed"], false);
        assert_eq!(failed["activated"], false);
        assert!(matches!(
            store.finish_skill_replay(&admin, &old, &result).await,
            Err(Error::Conflict(_))
        ));
        assert!(
            store
                .pin_skill(
                    &admin,
                    seat,
                    "verify-match",
                    SkillPin {
                        expected: None,
                        version: Some(good)
                    }
                )
                .await
                .is_err()
        );
        assert_eq!(
            run_skill(&store, &admin, seat, good, profile.id)
                .await
                .ok()
                .unwrap()["activated"],
            true
        );
        let revision = store
            .suggest_skill(
                &admin,
                source.id,
                new("Compare verified remittance references.", correction),
            )
            .await
            .unwrap();
        assert_eq!(
            run_skill(&store, &admin, seat, revision, profile.id)
                .await
                .ok()
                .unwrap()["activated"],
            true
        );
        store
            .pin_skill(
                &admin,
                seat,
                "verify-match",
                SkillPin {
                    expected: Some(revision),
                    version: Some(good),
                },
            )
            .await
            .unwrap();

        let task = store
            .submit(&admin, seat, "New match", json!({}), "after-skill")
            .await
            .unwrap();
        let lease = store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), task.id);
        let plan = store.plan_live(&lease).await.unwrap();
        assert_eq!(plan.skills[0].version, good);
        let effect: Effect = serde_json::from_value(json!({"capability":"fixture.record.put",
            "target":{"connection":con.id,"resource":"invoice-1"},"arguments":{"value":"matched"}}))
        .unwrap();
        let proposal = store.propose(&lease, effect).await.unwrap();
        assert!(matches!(
            store.prepare_live(&lease, proposal).await.unwrap(),
            Preparation::WaitingReview
        ));
        let pending = store.detail(&admin, task.id).await.unwrap().review.unwrap();
        store
            .approve(&admin, pending.id, &pending.digest)
            .await
            .unwrap();
        store.revoke_feedback(&admin, correction).await.unwrap();
        let lease = store.claim_live().await.unwrap().unwrap();
        assert!(matches!(
            store.prepare_live(&lease, proposal).await,
            Err(Error::Conflict(_))
        ));
        let dispatches: i64 = sqlx::query_scalar("SELECT count(*) FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(dispatches, 0);
        store.hold(&lease, "evidence_revoked").await.unwrap();
        let new_task = store
            .submit(&admin, seat, "Independent match", json!({}), "future")
            .await
            .unwrap();
        let lease = store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), new_task.id);
        assert!(store.plan_live(&lease).await.unwrap().skills.is_empty());
        assert!(
            store
                .seat_skills(&admin, seat)
                .await
                .unwrap()
                .iter()
                .all(|s| s.method.is_none())
        );
        server.abort();
    }
}
