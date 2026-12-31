use super::*;
use crate::execute::workplace::fixture_model;
use axum::{
    Json, Router,
    http::HeaderMap,
    routing::{get, post},
};
use openemployee_domain::{
    Grant, Mode, RolePack,
    integrations::{DataRule, ModelProfile},
    presets::Preset,
};
use openemployee_store::{
    Deploy, Human, Keyring, NewConnection, RegisterModel, SeatBudget, Step, Store,
};
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

// Use a fresh task and approval for each response. Retrying the first
// scenario would exercise a different revision and could hide a lost step.
macro_rules! write_faults {
    ($name:ident, $capability:literal, |$pool:ident| $setup:block) => {
        write_faults!($name, $capability, |$pool| $setup, |route| route);
    };
    ($name:ident, $capability:literal, |$pool:ident| $setup:block, |$route:pat_param| $read:expr) => {
        write_faults!($name, $capability, |$pool| $setup, |$route| $read, 1);
    };
    ($name:ident, $capability:literal, |$pool:ident| $setup:block, |$route:pat_param| $read:expr, $reads:literal) => {
        mod $name {
            use super::*;

            async fn prepared($pool: sqlx::PgPool) -> (Run, usize, String) $setup

            #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
            #[ignore = "requires a disposable Postgres cluster"]
            async fn refused_preflight(pool: sqlx::PgPool) {
                let (run, step, $route) = prepared(pool).await;
                let path: String = $read;
                run.refused_preflight($capability, step - 1, &path).await;
            }

            #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
            #[ignore = "requires a disposable Postgres cluster"]
            async fn denied_write(pool: sqlx::PgPool) {
                let (run, step, path) = prepared(pool).await;
                run.refused_write($capability, step, &path, axum::http::StatusCode::FORBIDDEN).await;
            }

            #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
            #[ignore = "requires a disposable Postgres cluster"]
            async fn throttled_write(pool: sqlx::PgPool) {
                let (run, step, path) = prepared(pool).await;
                run.refused_write($capability, step, &path, axum::http::StatusCode::TOO_MANY_REQUESTS).await;
            }

            #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
            #[ignore = "requires a disposable Postgres cluster"]
            async fn withdrawn_after_write(pool: sqlx::PgPool) {
                let (run, step, path) = prepared(pool).await;
                run.withdrawn_after_write($capability, step, &path).await;
            }

            #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
            #[ignore = "requires a disposable Postgres cluster"]
            async fn refused_confirmation(pool: sqlx::PgPool) {
                let (run, step, path) = prepared(pool).await;
                let $route = path.clone();
                let proof: String = $read;
                run.refused_confirmation($capability, step, &path, $reads, &proof).await;
            }
        }
    };
}

mod airtable;
mod asana;
mod calendar;
mod clickup;
mod confluence;
mod crm;
mod freshdesk;
mod github_delivery;
mod gitlab;
mod gitlab_delivery;
mod issue_creation;
mod issue_publication;
mod kubernetes;
mod mediawiki;
mod notion;
mod personio;
mod personio_reads;
mod provider_probe;
mod quickbooks;
mod receipt_commit;
mod refusal;
mod stripe;
mod testrail;
mod zendesk_reply;
mod zendesk_status;

const TOKEN: &str = "synthetic-job-access";

fn authenticated_call(headers: &HeaderMap) {
    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
}

struct Run {
    provider: provider_probe::Probe,
    runtime: Runtime,
    store: Store,
    admin: Human,
    key: Keyring,
    task: Uuid,
    connection: Uuid,
    server: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct PauseReply {
    applied: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}

impl PauseReply {
    async fn after_change(&self) {
        self.applied.notify_one();
        self.resume.notified().await;
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Run {
    async fn interrupt_after_change(&self, pause: &PauseReply) -> (Runtime, Store, Uuid) {
        // Drop the actual dispatch future while the provider holds its response.
        tokio::select! {
            _ = pause.applied.notified() => {},
            step = self.step() => panic!("provider never reached the commit barrier: {step:?}"),
        }
        pause.resume.notify_one();
        let db = Store::from_pool(self.store.postgres().clone())
            .await
            .unwrap();
        let attempt=sqlx::query_scalar("SELECT a.id FROM attempts a JOIN proposals p ON p.id=a.proposal_id WHERE p.task_id=$1 AND a.outcome='dispatching' AND p.state='dispatching'")
            .bind(self.task).fetch_one(db.postgres()).await.unwrap();
        let lease = sqlx::query(
            "UPDATE leases SET expires_at=clock_timestamp()-interval '1 second' WHERE task_id=$1",
        )
        .bind(self.task)
        .execute(db.postgres())
        .await
        .unwrap();
        assert_eq!(lease.rows_affected(), 1);
        assert_eq!(db.sweep_expired().await.unwrap(), 1);
        let runtime = Runtime::new(Duration::from_secs(15)).unwrap();
        assert_eq!(
            runtime.step(&db, Some(&self.key)).await.unwrap(),
            Step::Idle
        );
        assert_eq!(
            db.detail(&self.admin, self.task).await.unwrap().task.state,
            "needs_reconciliation"
        );
        (runtime, db, attempt)
    }

    async fn start(
        pool: sqlx::PgPool,
        app: Router,
        preset: Preset,
        prefix: &str,
        role: &str,
        target: &str,
        steps: Value,
    ) -> Self {
        let provider = provider_probe::Probe::default();
        let app = provider.layer(app).route(
            "/model",
            if matches!(preset, Preset::Airtable) {
                post(airtable::model)
            } else if matches!(preset, Preset::GithubDelivery) {
                post(github_delivery::swarm::model)
            } else {
                post(fixture_model)
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let path = std::env::temp_dir().join(format!("oe-jobs-{}", Uuid::new_v4()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .mode(0o600)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(Keyring::generate().as_ref()).unwrap();
        let key = Keyring::load(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Job fixtures", "Operator").await.unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let team = store.add_team(&admin, "Operations").await.unwrap();
        let model = store
            .register_model(
                &admin,
                RegisterModel {
                    profile: ModelProfile {
                        label: "Deterministic job".into(),
                        endpoint: format!("{root}/model"),
                        model: "fixture".into(),
                        quote_review_tokens: Default::default(),
                        direct_task_replies: false,
                        omit_knowledge_answer_response_format: false,
                        omit_worker_response_format: false,
                        max_call_micros: Some(0),
                        data: DataRule::AllAuthorized,
                        teams: Default::default(),
                        seats: Default::default(),
                    },
                    credential: None,
                },
                None,
            )
            .await
            .unwrap();
        let connection = |operations| NewConnection {
            team_id: Some(team.id),
            label: preset.provider().into(),
            provider: preset.provider().into(),
            endpoint: format!("{root}{prefix}"),
            credential: Some(if matches!(preset, Preset::Testrail) {
                format!("{}:{TOKEN}", testrail::EMAIL)
            } else {
                TOKEN.into()
            }),
            operations,
        };
        let mut tampered = preset.operations();
        tampered[0].path.clear();
        // Jira supports custom operations. Only the importer requires its
        // exact preset, so use the empty path for the registration check.
        if !matches!(preset, Preset::JiraCloud | Preset::JiraDataCenter) {
            tampered[0]
                .path
                .push(openemployee_domain::integrations::Segment::Literal {
                    text: "everything".into(),
                });
        }
        assert!(
            store
                .register_connection(&admin, connection(tampered), Some(&key))
                .await
                .is_err()
        );
        if matches!(preset, Preset::Testrail) {
            for host in [
                "https://qa.testrail.io.other.invalid",
                "https://qa.testrail.io/index.php",
                "https://qa.testrail.io:8080",
            ] {
                let mut other = connection(preset.operations());
                other.endpoint = host.into();
                assert!(
                    store
                        .register_connection(&admin, other, Some(&key))
                        .await
                        .is_err()
                );
            }
            let mut other = connection(preset.operations());
            other.credential = Some(TOKEN.into());
            assert!(
                store
                    .register_connection(&admin, other, Some(&key))
                    .await
                    .is_err()
            );
        }
        if matches!(preset, Preset::Mediawiki) {
            let mut wrong = connection(preset.operations());
            wrong.endpoint = format!("{root}/w/api.php");
            assert!(
                store
                    .register_connection(&admin, wrong, Some(&key))
                    .await
                    .is_err()
            );
            let mut alias = connection(preset.operations());
            alias.provider = "company.custom".into();
            assert!(
                store
                    .register_connection(&admin, alias, Some(&key))
                    .await
                    .is_err()
            );
            let unpaired = connection(vec![preset.operations().remove(1)]);
            assert!(
                store
                    .register_connection(&admin, unpaired, Some(&key))
                    .await
                    .is_err()
            );
        }
        if matches!(preset, Preset::Notion) {
            let mut other = connection(preset.operations());
            other.endpoint = "https://api.notion.com.example.invalid/v1".into();
            assert!(
                store
                    .register_connection(&admin, other, Some(&key))
                    .await
                    .is_err()
            );
        }
        if matches!(preset, Preset::Airtable) {
            let mut other = connection(preset.operations());
            other.endpoint = "https://api.airtable.com.other.invalid/v0".into();
            assert!(
                store
                    .register_connection(&admin, other, Some(&key))
                    .await
                    .is_err()
            );
        }
        if matches!(preset, Preset::Freshdesk) {
            let mut other = connection(preset.operations());
            other.endpoint = "https://example.freshdesk.com.other.invalid/api/v2".into();
            assert!(
                store
                    .register_connection(&admin, other, Some(&key))
                    .await
                    .is_err()
            );
            let mut invalid = connection(preset.operations());
            invalid.credential = Some("name:password".into());
            assert!(
                store
                    .register_connection(&admin, invalid, Some(&key))
                    .await
                    .is_err()
            );
        }
        if matches!(preset, Preset::Zendesk) {
            let mut standalone = connection(preset.operations());
            standalone
                .operations
                .retain(|op| op.capability != ZENDESK_STATUS);
            assert!(
                store
                    .register_connection(&admin, standalone, Some(&key))
                    .await
                    .is_err()
            );
            let mut foreign = connection(preset.operations());
            foreign.endpoint = "https://help.zendesk.com.other.invalid/api/v2".into();
            assert!(
                store
                    .register_connection(&admin, foreign, Some(&key))
                    .await
                    .is_err()
            );
        }
        if matches!(preset, Preset::Clickup) {
            let mut other = connection(preset.operations());
            other.endpoint = "https://api.clickup.com.other.invalid/api/v2".into();
            assert!(
                store
                    .register_connection(&admin, other, Some(&key))
                    .await
                    .is_err()
            );
            let mut personal = connection(preset.operations());
            personal.credential = Some("pk_fixture".into());
            assert!(
                store
                    .register_connection(&admin, personal, Some(&key))
                    .await
                    .is_err()
            );
        }
        let id = store
            .register_connection(&admin, connection(preset.operations()), Some(&key))
            .await
            .unwrap()
            .id;
        let mut bindings = std::collections::BTreeSet::new();
        for operation in preset.operations() {
            if matches!(preset, Preset::Personio)
                && !steps
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|step| step["capability"] == operation.capability)
            {
                // A standalone employment read needs neither profile access nor a write.
                continue;
            }
            if matches!(
                preset,
                Preset::JiraCloud | Preset::JiraDataCenter | Preset::Linear
            ) && operation.capability != "tracker.issue.read"
            {
                continue;
            }
            if matches!(preset, Preset::GithubIssues)
                && !matches!(
                    (operation.capability.as_str(), target),
                    ("tracker.issue.read", _)
                        | ("tracker.issue.comment", "7")
                        | ("tracker.issue.create", "issues")
                )
            {
                continue;
            }
            if matches!(preset, Preset::Zendesk) {
                let scoped = matches!(
                    operation.capability.as_str(),
                    "support.case.status" | "support.case.reply"
                );
                if scoped != target.contains('/')
                    || (operation.capability == "support.case.reply"
                        && !steps
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|step| step["capability"] == operation.capability))
                {
                    continue;
                }
            }
            if matches!(preset, Preset::GoogleCalendar | Preset::MicrosoftGraph)
                && !openemployee_domain::presets::calendar::invitation(&operation.capability)
            {
                continue;
            }
            let arguments = match operation.capability.as_str() {
                "tracker.issue.create" => [
                    ("repository".into(), vec![json!("example/desk")]),
                    ("author_id".into(), vec![json!("29")]),
                ]
                .into(),
                "tracker.issue.comment" => [
                    ("repository".into(), vec![json!("example/desk")]),
                    ("issue_id".into(), vec![json!("671")]),
                    ("author_id".into(), vec![json!("29")]),
                ]
                .into(),
                "calendar.event.reschedule" if matches!(preset, Preset::MicrosoftGraph) => [
                    (
                        "attendees".into(),
                        vec![json!(calendar::roster(&steps[0]["arguments"]))],
                    ),
                    ("conditional_updates_verified".into(), vec![json!(true)]),
                ]
                .into(),
                "calendar.event.create"
                | "calendar.event.reschedule"
                | "calendar.event.responses"
                | "calendar.event.cancellation_status" => [(
                    "attendees".into(),
                    vec![json!(calendar::roster(&steps[0]["arguments"]))],
                )]
                .into(),
                "qa.retest.record" => [("comparison".into(), vec![testrail::comparison()])].into(),
                "project.task.read" | "project.risk.update"
                    if matches!(preset, Preset::Airtable) =>
                {
                    [("transition".into(), vec![airtable::transition()])].into()
                }
                "knowledge.wiki.read" | "knowledge.wiki.amend" => {
                    [("workflow".into(), vec![mediawiki::workflow()])].into()
                }
                "knowledge.page.read" | "knowledge.page.review"
                    if matches!(preset, Preset::Notion) =>
                {
                    [("workflow".into(), vec![notion::workflow()])].into()
                }
                "knowledge.page.review" | "knowledge.page.review.restore" => {
                    [("property_id".into(), vec![json!("87")])].into()
                }
                "project.task.assign" | "project.task.estimate"
                    if matches!(preset, Preset::Clickup) =>
                {
                    [
                        ("assignee".into(), vec![json!(812)]),
                        (
                            "estimate_ms".into(),
                            vec![json!(3_600_000), json!(7_200_000)],
                        ),
                    ]
                    .into()
                }
                "support.case.assign" | "support.case.pending" => {
                    [("responder_id".into(), vec![json!(38)])].into()
                }
                "support.case.reply" => {
                    [("workflow".into(), vec![zendesk_reply::workflow()])].into()
                }
                "crm.opportunity.assign" => [(
                    "owner".into(),
                    vec![json!(match preset {
                        Preset::Salesforce => crm::SF_OWNER,
                        Preset::Hubspot => crm::HS_OWNER,
                        _ => unreachable!(),
                    })],
                )]
                .into(),
                "project.task.assign" => [("assignee".into(), vec![json!("912")])].into(),
                "development.issue.assign" => [("assignee".into(), vec![json!(912)])].into(),
                _ => Default::default(),
            };
            let clickup_write =
                matches!(preset, Preset::Clickup) && operation.capability != "project.task.read";
            let reviewed_write = clickup_write
                || matches!(
                    operation.capability.as_str(),
                    "support.case.assign"
                        | "tracker.issue.comment"
                        | "tracker.issue.create"
                        | "calendar.event.create"
                        | "calendar.event.reschedule"
                        | "support.case.pending"
                        | "support.case.reply"
                        | "knowledge.page.review"
                        | "knowledge.page.review.restore"
                        | "knowledge.wiki.amend"
                        | "project.risk.update"
                );
            let resource = if matches!(preset, Preset::GithubIssues)
                && operation.capability == "tracker.issue.read"
            {
                "7"
            } else {
                target
            };
            let grant = Grant {
                connection: id,
                capability: operation.capability,
                resource: resource
                    .split('/')
                    .take(operation.resource_depth.unwrap())
                    .collect::<Vec<_>>()
                    .join("/"),
                include_children: false,
                require_review: reviewed_write,
                expires_at: None,
                arguments,
            };
            if !grant.arguments.is_empty() {
                let mut broad = grant.clone();
                broad.arguments.clear();
                assert!(store.allow_binding(&admin, team.id, broad).await.is_err());
            }
            if grant.capability == "support.case.status" {
                let mut broad = grant.clone();
                broad.include_children = true;
                broad.resource = "31".into();
                assert!(store.allow_binding(&admin, team.id, broad).await.is_err());
            }
            if matches!(
                grant.capability.as_str(),
                "tracker.issue.comment" | "tracker.issue.create"
            ) {
                let mut different_repo = grant.clone();
                different_repo
                    .arguments
                    .insert("repository".into(), vec![json!("example/other")]);
                assert!(
                    store
                        .allow_binding(&admin, team.id, different_repo)
                        .await
                        .is_err()
                );
            }
            if grant.capability == "calendar.event.reschedule" {
                let mut unchecked = grant.clone();
                unchecked.require_review = false;
                assert!(
                    store
                        .allow_binding(&admin, team.id, unchecked)
                        .await
                        .is_err()
                );
                if matches!(preset, Preset::MicrosoftGraph) {
                    let mut unverified = grant.clone();
                    unverified.arguments.remove("conditional_updates_verified");
                    assert!(
                        store
                            .allow_binding(&admin, team.id, unverified)
                            .await
                            .is_err()
                    );
                }
            }
            if clickup_write {
                for field in ["assignee", "estimate_ms"] {
                    let mut partial = grant.clone();
                    partial.arguments.remove(field);
                    assert!(store.allow_binding(&admin, team.id, partial).await.is_err());
                }
                let mut large = grant.clone();
                large
                    .arguments
                    .insert("estimate_ms".into(), vec![json!(32_400_000)]);
                assert!(store.allow_binding(&admin, team.id, large).await.is_err());
            }
            if matches!(preset, Preset::Testrail) {
                let mut mixed = grant.clone();
                mixed
                    .arguments
                    .get_mut("comparison")
                    .unwrap()
                    .push(testrail::comparison());
                assert!(store.allow_binding(&admin, team.id, mixed).await.is_err());
                let mut broad = grant.clone();
                broad.include_children = true;
                assert!(store.allow_binding(&admin, team.id, broad).await.is_err());
            } else if matches!(preset, Preset::Airtable) {
                let mut broad = grant.clone();
                broad.include_children = true;
                assert!(store.allow_binding(&admin, team.id, broad).await.is_err());
                let mut mixed = grant.clone();
                mixed
                    .arguments
                    .get_mut("transition")
                    .unwrap()
                    .push(airtable::transition());
                assert!(store.allow_binding(&admin, team.id, mixed).await.is_err());
            } else if matches!(preset, Preset::Mediawiki) {
                let mut unverified = grant.clone();
                unverified.arguments.get_mut("workflow").unwrap()[0]["conditional_updates_verified"] =
                    json!(false);
                assert!(
                    store
                        .allow_binding(&admin, team.id, unverified)
                        .await
                        .is_err()
                );
            } else if matches!(preset, Preset::Notion) {
                let mut multiple = grant.clone();
                multiple
                    .arguments
                    .get_mut("workflow")
                    .unwrap()
                    .push(notion::workflow());
                assert!(
                    store
                        .allow_binding(&admin, team.id, multiple)
                        .await
                        .is_err()
                );
            } else if matches!(
                grant.capability.as_str(),
                "knowledge.page.review" | "knowledge.page.review.restore"
            ) {
                let mut broad = grant.clone();
                broad
                    .arguments
                    .insert("property_id".into(), vec![json!("87"), json!("88")]);
                assert!(store.allow_binding(&admin, team.id, broad).await.is_err());
            }
            if reviewed_write {
                let mut unreviewed = grant.clone();
                unreviewed.require_review = false;
                assert!(
                    store
                        .allow_binding(&admin, team.id, unreviewed)
                        .await
                        .is_err()
                );
                let mut group = grant.clone();
                group.resource = "4".into();
                group.include_children = true;
                assert!(store.allow_binding(&admin, team.id, group).await.is_err());
            }
            if grant.capability == "crm.opportunity.assign" {
                let mut invalid = grant.clone();
                invalid
                    .arguments
                    .insert("owner".into(), vec![json!("sales-team")]);
                assert!(store.allow_binding(&admin, team.id, invalid).await.is_err());
                let mut broad = grant.clone();
                broad.include_children = true;
                assert!(store.allow_binding(&admin, team.id, broad).await.is_err());
            }
            bindings.insert(store.allow_binding(&admin, team.id, grant).await.unwrap());
        }
        let pack: RolePack = serde_json::from_str(role).unwrap();
        let digest = store.publish_role(&admin, pack.clone()).await.unwrap();
        let seat = store
            .deploy(
                &admin,
                Deploy {
                    team_id: team.id,
                    name: pack.title,
                    role: pack.role,
                    digest,
                    mode: Mode::Supervised,
                    primary: model.id,
                    fallback: None,
                    bindings,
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
        let task = store
            .submit(
                &admin,
                seat,
                "Check and update the assigned item",
                json!({"report":"Verified job evidence","steps":steps}),
                "one-assignment",
            )
            .await
            .unwrap()
            .id;
        // The step deadline also covers SQL on a shared integration-test host.
        // These fixtures inject explicit HTTP failure responses, not timers.
        let runtime = Runtime::new(Duration::from_secs(15)).unwrap();
        Self {
            provider,
            runtime,
            store,
            admin,
            key,
            task,
            connection: id,
            server,
        }
    }

    async fn step(&self) -> Step {
        self.runtime
            .step(&self.store, Some(&self.key))
            .await
            .unwrap()
    }

    async fn receipt(&self, attempt: Uuid) -> Value {
        self.store
            .detail(&self.admin, self.task)
            .await
            .unwrap()
            .receipts
            .into_iter()
            .find(|r| r.attempt_id == attempt)
            .unwrap()
            .evidence
    }

    async fn verified(&self) -> Value {
        let step = self.step().await;
        let Step::Verified {
            task_id,
            attempt_id,
        } = step
        else {
            panic!("not verified: {step:?}")
        };
        assert_eq!(task_id, self.task);
        self.receipt(attempt_id).await
    }

    async fn approve(&self) {
        assert_eq!(
            self.step().await,
            Step::AwaitingApproval { task_id: self.task }
        );
        let review = self
            .store
            .detail(&self.admin, self.task)
            .await
            .unwrap()
            .review
            .unwrap();
        assert!(
            self.store
                .approve(&self.admin, review.id, "stale-effect")
                .await
                .is_err()
        );
        self.store
            .approve(&self.admin, review.id, &review.digest)
            .await
            .unwrap();
    }

    async fn finish(&self) {
        assert_eq!(
            self.step().await,
            Step::OutcomeReview { task_id: self.task }
        );
        let detail = self.store.detail(&self.admin, self.task).await.unwrap();
        self.store
            .verify_outcome(
                &self.admin,
                self.task,
                detail.task.revision,
                Some("Verified job evidence"),
            )
            .await
            .unwrap();
        assert_eq!(
            self.store
                .detail(&self.admin, self.task)
                .await
                .unwrap()
                .task
                .state,
            "done"
        );
    }
}

const SUPPORT: &str = include_str!("../../../../../fixtures/roles/customer-support.json");
const ORIGINAL: &str = "2026-03-15T10:00:00Z";
const UPDATED: &str = "2026-03-15T10:01:00Z";

async fn zendesk(pool: sqlx::PgPool) -> (Run, Arc<Mutex<Value>>, Arc<Mutex<Vec<Value>>>) {
    let current = Arc::new(Mutex::new(
        json!({"ticket":{"id":52,"priority":"normal","status":"open",
        "subject":"Checkout blocked","description":"Private context","updated_at":ORIGINAL}}),
    ));
    let writes = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new().route(
        "/api/v2/tickets/52",
        get({
            let current = current.clone();
            move |headers: HeaderMap| async move {
                authenticated_call(&headers);
                Json(current.lock().unwrap().clone())
            }
        })
        .put({
            let current = current.clone();
            let writes = writes.clone();
            move |headers: HeaderMap, Json(body): Json<Value>| async move {
                authenticated_call(&headers);
                writes.lock().unwrap().push(body);
                let mut value = current.lock().unwrap();
                value["ticket"]["priority"] = json!("high");
                value["ticket"]["updated_at"] = json!(UPDATED);
                Json(value.clone())
            }
        }),
    );
    let run = Run::start(pool,app,Preset::Zendesk,"/api/v2",SUPPORT,"52",json!([
        {"capability":"support.case.read","resource":"52","arguments":{}},
        {"capability":"support.case.classify","resource":"52","arguments":{"priority":"high","updated_stamp":ORIGINAL}}
    ])).await;
    (run, current, writes)
}

write_faults!(write_classify, "support.case.classify", |pool| {
    let (run, _, _) = zendesk(pool).await;
    run.verified().await;
    run.approve().await;
    (run, 2, "/api/v2/tickets/52".into())
});

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_classification_checks_the_exact_version_and_minimizes_receipts(
    pool: sqlx::PgPool,
) {
    let (run, _, writes) = zendesk(pool).await;
    assert_eq!(
        run.verified().await,
        json!({"ticket":{"id":52,"priority":"normal","status":"open",
        "subject":"Checkout blocked","updated_at":ORIGINAL}})
    );
    run.approve().await;
    assert!(writes.lock().unwrap().is_empty());
    assert_eq!(
        run.verified().await,
        json!({"ticket":{"id":52,"priority":"high","updated_at":UPDATED}})
    );
    assert_eq!(
        *writes.lock().unwrap(),
        vec![json!({"ticket":{"priority":"high","safe_update":true,"updated_stamp":ORIGINAL}})]
    );
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_never_overwrites_an_intervening_edit(pool: sqlx::PgPool) {
    let (run, current, writes) = zendesk(pool).await;
    run.verified().await;
    run.approve().await;
    current.lock().unwrap()["ticket"]["updated_at"] = json!(UPDATED);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(writes.lock().unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_lost_reply_waits_for_complete_evidence_once(pool: sqlx::PgPool) {
    let (run, _, site) = zendesk(pool).await;
    run.verified().await;
    run.approve().await;
    let route = "/api/v2/tickets/52";
    let id = run.lost_reply(route).await;
    assert_eq!(
        run.recover_once(&run.runtime, &run.store, id, 1, route)
            .await,
        json!({"ticket":{"id":52,"priority":"high","updated_at":UPDATED}})
    );
    assert_eq!(site.lock().unwrap().len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_interrupted_dispatch_rejects_late_and_partial_readbacks(pool: sqlx::PgPool) {
    let (run, _, site) = zendesk(pool).await;
    run.verified().await;
    run.approve().await;
    let route = "/api/v2/tickets/52";
    let (runtime, db, id) = run.interrupted(2, route).await;
    assert_eq!(
        run.recover_once(&runtime, &db, id, 1, route).await,
        json!({"ticket":{"id":52,"priority":"high","updated_at":UPDATED}})
    );
    assert_eq!(site.lock().unwrap().len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let (run, _, writes) = zendesk(pool).await;
    let evidence = run
        .retry_worker_read(1, "/api/v2/tickets/52", "/ticket/id", json!(53))
        .await;
    assert_eq!(evidence["ticket"]["id"], 52);
    assert!(writes.lock().unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = zendesk(pool).await.0;
    let evidence = run
        .interrupted_read(1, "/api/v2/tickets/52", "support.case.read")
        .await;
    assert_eq!(evidence["ticket"]["id"], 52);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, record, writes) = zendesk(pool).await;
    let before = record.lock().unwrap().clone();
    run.verified().await;
    run.approve().await;
    assert_eq!(run.verified().await["ticket"]["updated_at"], UPDATED);
    run.old_replica_after_write(1, "/api/v2/tickets/52", before)
        .await;
    assert_eq!(writes.lock().unwrap().len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_stale_worker_read(pool: sqlx::PgPool) {
    let run = zendesk(pool).await.0;
    run.stale_read(
        1,
        "/api/v2/tickets/52",
        "/ticket/updated_at",
        json!("2026-03-15T09:59:00Z"),
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_withdrawal_during_worker_read(pool: sqlx::PgPool) {
    let run = zendesk(pool).await.0;
    run.revoke_read(1, "/api/v2/tickets/52").await;
}
