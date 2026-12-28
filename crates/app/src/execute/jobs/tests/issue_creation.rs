use super::*;
use axum::{
    extract::{OriginalUri, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use openemployee_domain::presets::issue_create::{self, CAPABILITY};
use openemployee_store::{PublishIssue, Revocable, Track};

mod chat;
mod import;
mod role;

const REPO: &str = "/repos/example/desk";
const TITLE: &str = "Review the shipping update";
const BODY: &str = "Collect feedback.\nCheck the release date.";
type Shared = Arc<Mutex<Site>>;

#[derive(Default)]
struct Site {
    problem: &'static str,
    sent: Vec<Value>,
    next_issue: Option<(u64, u64)>,
    item: Option<Value>,
    reads: usize,
    revoke: Option<(Store, Human, Uuid)>,
    recent: Vec<String>,
    revoke_during_list: Option<(Store, Human, Uuid)>,
}

fn base(headers: &HeaderMap) -> String {
    authenticated_call(headers);
    format!("http://{}{REPO}", headers["host"].to_str().unwrap())
}

async fn user(State(s): State<Shared>, headers: HeaderMap) -> Json<Value> {
    authenticated_call(&headers);
    let problem = s.lock().unwrap().problem;
    if problem.starts_with("large") {
        return Json(
            json!({"id":29,"login":if problem=="large-invalid" {"reader&state=closed"} else {"desk-bot"}}),
        );
    }
    Json(json!({"id":if problem == "wrong-user" {30} else {29}}))
}

async fn repo(State(s): State<Shared>, headers: HeaderMap) -> Json<Value> {
    let url = base(&headers);
    let (problem, revoke) = {
        let mut site = s.lock().unwrap();
        (site.problem, site.revoke.take())
    };
    if let Some((store, admin, connection)) = revoke {
        store
            .revoke(&admin, Revocable::Connection, connection)
            .await
            .unwrap();
    }
    Json(
        json!({"url":url,"full_name":if problem=="moved" {"example/other"} else {"example/desk"},
        "archived":problem=="archived","has_issues":true,"disabled":false}),
    )
}

async fn publish(
    State(s): State<Shared>,
    headers: HeaderMap,
    Json(data): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let url = base(&headers);
    let mut site = s.lock().unwrap();
    site.sent.push(data.clone());
    let (number, id) = site.next_issue.take().unwrap_or((7, 671));
    let item = json!({"url":format!("{url}/issues/{number}"),"repository_url":url,
                "number":number,"id":id,"user":{"id":29},"title":data["title"],
                "body":data["body"],"private":"never store"});
    site.item = Some(item.clone());
    if site.problem == "lost" {
        return (StatusCode::BAD_GATEWAY, Json(json!({})));
    }
    (StatusCode::CREATED, Json(item))
}

async fn direct(State(s): State<Shared>, headers: HeaderMap) -> Json<Value> {
    authenticated_call(&headers);
    let mut site = s.lock().unwrap();
    site.reads += 1;
    let mut item = site.item.clone().unwrap();
    match site.problem {
        "large-time-changed" => item["created_at"] = json!("2019-04-06T12:00:00Z"),
        "edited" => item["body"] = json!("Different"),
        "retitled" => item["title"] = json!("Other"),
        "reused" => item["id"] = json!(672),
        "pull" => item["pull_request"] = json!({}),
        "foreign" => item["user"]["id"] = json!(30),
        "renumbered" => item["number"] = json!(8),
        "other" => item["repository_url"] = json!("https://example.invalid/repos/other/desk"),
        _ => {}
    }
    Json(item)
}

async fn list(State(s): State<Shared>, uri: OriginalUri, headers: HeaderMap) -> Response {
    authenticated_call(&headers);
    if s.lock().unwrap().problem.starts_with("large") {
        return large_list(s, uri).await;
    }
    assert_eq!(uri.query(), Some("state=all&per_page=100"));
    let site = s.lock().unwrap();
    let mut item = site.item.clone().unwrap();
    match site.problem {
        "missing" => return Json(json!([])).into_response(),
        "duplicate" => return Json(json!([item, item])).into_response(),
        "also-edited" => {
            let mut other = item.clone();
            other["body"] = json!(format!("Some changes {}", item["body"].as_str().unwrap()));
            return Json(json!([item, other])).into_response();
        }
        "plain" => item["body"] = json!(BODY),
        "partial" => return (StatusCode::PARTIAL_CONTENT, Json(json!([item]))).into_response(),
        "paged" => {
            return (
                [("link", "<https://example.invalid>; rel=next")],
                Json(json!([item])),
            )
                .into_response();
        }
        _ => {}
    }
    Json(json!([{"body":BODY},item])).into_response()
}

async fn large_list(s: Shared, uri: OriginalUri) -> Response {
    let (mut item, problem, revoke) = {
        let mut site = s.lock().unwrap();
        let first = uri.query() == Some("state=all&per_page=100");
        let revoke = if first == (site.problem == "large-revoke-first") {
            site.revoke_during_list.take()
        } else {
            None
        };
        (site.item.clone().unwrap(), site.problem, revoke)
    };
    if let Some((store, admin, connection)) = revoke {
        store
            .revoke(&admin, Revocable::Connection, connection)
            .await
            .unwrap();
    }
    let link = [(
        "link",
        "<https://example.invalid/not-a-destination>; rel=next",
    )];
    if uri.query() == Some("state=all&per_page=100") {
        let mut page = vec![json!({"body":"Earlier unrelated work"}); 100];
        if problem == "large-conflict" {
            let mut prior = item.clone();
            prior["id"] = json!(975);
            page[0] = prior;
        }
        return (link, Json(page)).into_response();
    }
    let url = reqwest::Url::parse(&format!("http://localhost{}", uri.0)).unwrap();
    let query = url
        .query_pairs()
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(query.len(), 4);
    assert_eq!(query["state"], "all");
    assert_eq!(query["per_page"], "100");
    assert_eq!(query["creator"], "desk-bot");
    s.lock().unwrap().recent.push(query["since"].to_string());
    match problem {
        "large-missing" => return Json(json!([])).into_response(),
        "large-paged" => return (link, Json(json!([item]))).into_response(),
        "large-partial" => {
            return (StatusCode::PARTIAL_CONTENT, Json(json!([item]))).into_response();
        }
        "large-duplicate" => return Json(json!([item, item])).into_response(),
        "large-wrong-creator" => item["user"]["login"] = json!("other"),
        "large-wrong-id" => item["user"]["id"] = json!(30),
        "large-no-clock" => item["created_at"] = Value::Null,
        "large-stale" => item["created_at"] = json!("2020-01-01T04:00:01Z"),
        "large-future" => {
            item["created_at"] = json!("2099-01-01T04:00:01Z");
            item["updated_at"] = item["created_at"].clone();
        }
        _ => {}
    }
    Json(json!([item])).into_response()
}

async fn setup(pool: sqlx::PgPool) -> (Run, Shared) {
    setup_with_rule(pool, issue_create::Rule::default()).await
}

async fn setup_with_rule(pool: sqlx::PgPool, rule: issue_create::Rule) -> (Run, Shared) {
    let site = Shared::default();
    let app = Router::new()
        .route("/user", get(user))
        .route(REPO, get(repo))
        .route("/repos/example/desk/issues", get(list).post(publish))
        .route("/repos/example/desk/issues/{number}", get(direct))
        .with_state(site.clone());
    let mut role: RolePack = serde_json::from_str(include_str!(
        "../../../../../../fixtures/roles/operations.json"
    ))
    .unwrap();
    role.capabilities = vec!["tracker.issue.read".into(), CAPABILITY.into()];
    role.issue_publication = rule;
    let run = Run::start(
        pool,
        app,
        Preset::GithubIssues,
        REPO,
        &serde_json::to_string(&role).unwrap(),
        "issues",
        json!([]),
    )
    .await;
    (run, site)
}

fn request(run: &Run) -> PublishIssue {
    PublishIssue {
        revision: 1,
        connection: run.connection,
        title: TITLE.into(),
        body: BODY.into(),
    }
}

async fn large_recovery(pool: sqlx::PgPool) -> (Run, Shared, Uuid, String) {
    use chrono::{DateTime, Duration, SecondsFormat, Utc};
    let (run, site) = setup(pool).await;
    run.store
        .propose_issue(&run.admin, run.task, request(&run))
        .await
        .unwrap();
    approve(&run).await;
    site.lock().unwrap().problem = "lost";
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("lost reply")
    };
    // Recovery can run days after an attempt. Its window must stay fixed.
    let started:DateTime<Utc>=sqlx::query_scalar(
        "UPDATE attempts SET started_at=started_at-interval '2 days' WHERE id=$1 RETURNING started_at")
        .bind(attempt_id).fetch_one(run.store.postgres()).await.unwrap();
    {
        let mut state = site.lock().unwrap();
        let item = state.item.as_mut().unwrap();
        item["user"]["login"] = json!("desk-bot");
        item["created_at"] = json!(started.to_rfc3339_opts(SecondsFormat::Secs, true));
        item["updated_at"] = json!(Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true));
    }
    (
        run,
        site,
        attempt_id,
        (started - Duration::seconds(301)).to_rfc3339_opts(SecondsFormat::Secs, true),
    )
}

async fn approve(run: &Run) -> String {
    let pending = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .review
        .unwrap();
    let args = &pending.effect.arguments;
    assert!(pending.github_issue && !pending.github_comment);
    assert_eq!(args["title"], TITLE);
    let body = args["body"].as_str().unwrap();
    assert!(body.starts_with(&format!("{BODY}\n\n<!-- openemployee-issue:")));
    assert!(
        run.store
            .approve(&run.admin, pending.id, "stale")
            .await
            .is_err()
    );
    run.store
        .approve(&run.admin, pending.id, &pending.digest)
        .await
        .unwrap();
    body.into()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn large_repo_recovery_uses_only_a_complete_creator_window_and_an_exact_read(
    pool: sqlx::PgPool,
) {
    let (run, site, attempt, since) = large_recovery(pool.clone()).await;
    let restarted = Store::from_pool(pool).await.unwrap();
    let recover = || {
        run.runtime
            .reconcile(&restarted, &run.admin, attempt, Some(&run.key))
    };
    for problem in [
        "large-invalid",
        "large-paged",
        "large-missing",
        "large-duplicate",
        "large-partial",
        "large-no-clock",
        "large-stale",
        "large-future",
        "large-conflict",
        "large-wrong-id",
        "large-wrong-creator",
        "large-time-changed",
    ] {
        site.lock().unwrap().problem = problem;
        assert!(!recover().await.unwrap(), "{problem}");
    }
    site.lock().unwrap().problem = "large";
    assert!(recover().await.unwrap());
    assert_eq!(run.receipt(attempt).await["issue_id"], "671");
    let state = site.lock().unwrap();
    assert_eq!(state.sent.len(), 1);
    assert_eq!(state.reads, 2);
    assert_eq!(state.recent, vec![since; 12]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn revoke_between_pages_stops_recovery_before_the_filtered_get(pool: sqlx::PgPool) {
    let (run, site, attempt, _) = large_recovery(pool).await;
    {
        let mut state = site.lock().unwrap();
        state.problem = "large-revoke-first";
        state.revoke_during_list = Some((run.store.clone(), run.admin.clone(), run.connection));
    }
    assert!(
        !run.runtime
            .reconcile(&run.store, &run.admin, attempt, Some(&run.key))
            .await
            .unwrap()
    );
    let state = site.lock().unwrap();
    assert!(state.recent.is_empty());
    assert_eq!(state.reads, 0);
    assert_eq!(state.sent.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn revoke_after_creator_filter_stops_recovery_before_the_final_get(pool: sqlx::PgPool) {
    let (run, site, attempt, since) = large_recovery(pool).await;
    {
        let mut state = site.lock().unwrap();
        state.problem = "large-revoke-second";
        state.revoke_during_list = Some((run.store.clone(), run.admin.clone(), run.connection));
    }
    assert!(
        !run.runtime
            .reconcile(&run.store, &run.admin, attempt, Some(&run.key))
            .await
            .unwrap()
    );
    let state = site.lock().unwrap();
    assert_eq!(state.recent, vec![since]);
    assert_eq!(state.reads, 0);
    assert_eq!(state.sent.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn publishes_once_with_exact_review_and_no_assignment_transfer(pool: sqlx::PgPool) {
    let (run, site) = setup(pool.clone()).await;
    let state = run
        .store
        .issue_publication(&run.admin, run.task)
        .await
        .unwrap();
    assert!(state.published.is_none());
    assert_eq!(state.choices.len(), 1);
    assert_eq!(state.choices[0].repository, "example/desk");
    assert_eq!(
        run.store
            .tracker_choices(&run.admin, run.task)
            .await
            .unwrap()
            .len(),
        1
    );
    let submit = || run.store.propose_issue(&run.admin, run.task, request(&run));
    let (first, second) = tokio::join!(submit(), submit());
    assert_ne!(first.is_ok(), second.is_ok());
    assert!(run.store.claim_live().await.unwrap().is_none());
    assert_eq!(
        run.store
            .decisions(&run.admin, Default::default())
            .await
            .unwrap()
            .items
            .len(),
        1
    );
    let body = approve(&run).await;
    assert!(site.lock().unwrap().sent.is_empty());
    let proof = run.verified().await;
    assert_eq!(
        proof,
        json!({"operation":CAPABILITY,"repository":"example/desk","author_id":"29",
        "number":"7","issue_id":"671","title_sha256":openemployee_domain::sha256(TITLE.as_bytes()),
        "body_sha256":openemployee_domain::sha256(body.as_bytes())})
    );
    let restarted = Store::from_pool(pool).await.unwrap();
    let state = restarted
        .issue_publication(&run.admin, run.task)
        .await
        .unwrap();
    assert!(state.choices.is_empty());
    assert_eq!(state.published.unwrap().issue_id, "671");
    let seat = restarted
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .task
        .seat_id;
    let other = restarted
        .submit(&run.admin, seat, "Other task", json!({}), "another")
        .await
        .unwrap();
    assert!(
        restarted
            .tracker_choices(&run.admin, other.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        restarted
            .link_tracker(
                &run.admin,
                other.id,
                Track {
                    revision: other.revision,
                    connection: run.connection,
                    resource: "7".into(),
                    confirm_upstream_id: None
                }
            )
            .await
            .is_err()
    );
    assert!(
        restarted
            .tracker_health(&run.admin, run.task)
            .await
            .unwrap()
            .is_none()
    );
    let mut again = request(&run);
    again.revision = 2;
    assert!(
        restarted
            .propose_issue(&run.admin, run.task, again)
            .await
            .is_err()
    );
    let lease = restarted.claim_live().await.unwrap().unwrap();
    let plan = restarted.plan_live(&lease).await.unwrap();
    assert!(
        plan.tools
            .iter()
            .all(|tool| tool.grant.capability != CAPABILITY)
    );
    assert_eq!(plan.observations.len(), 1);
    assert_eq!(plan.observations[0].evidence, proof);
    let args = &plan.observations[0].effect.arguments;
    assert!(!args.contains_key("body") && !args.contains_key("title"));
    let s = site.lock().unwrap();
    assert_eq!(s.sent, vec![json!({"title":TITLE,"body":body})]);
    assert_eq!(s.reads, 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn lost_response_recovery_requires_one_unchanged_issue_and_never_reposts(pool: sqlx::PgPool) {
    let (run, site) = setup(pool.clone()).await;
    run.store
        .propose_issue(&run.admin, run.task, request(&run))
        .await
        .unwrap();
    approve(&run).await;
    site.lock().unwrap().problem = "lost";
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("missing uncertainty")
    };
    let restarted = Store::from_pool(pool).await.unwrap();
    assert!(restarted.claim_live().await.unwrap().is_none());
    let recover = || {
        run.runtime
            .reconcile(&restarted, &run.admin, attempt_id, Some(&run.key))
    };
    for problem in [
        "wrong-user",
        "moved",
        "missing",
        "partial",
        "paged",
        "duplicate",
        "also-edited",
        "plain",
        "edited",
        "retitled",
        "reused",
        "foreign",
        "pull",
        "other",
        "renumbered",
    ] {
        site.lock().unwrap().problem = problem;
        assert!(!recover().await.unwrap(), "{problem}");
    }
    site.lock().unwrap().problem = "";
    assert!(recover().await.unwrap());
    assert!(recover().await.is_err());
    assert_eq!(run.receipt(attempt_id).await["issue_id"], "671");
    let state = restarted
        .issue_publication(&run.admin, run.task)
        .await
        .unwrap();
    assert_eq!(state.published.unwrap().number, "7");
    assert!(state.choices.is_empty());
    assert_eq!(site.lock().unwrap().sent.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn human_selection_needs_a_current_unclaimed_task_and_review_authority(pool: sqlx::PgPool) {
    let (run, site) = setup(pool).await;
    let employee = run
        .store
        .add_employee(&run.admin, "Other reader")
        .await
        .unwrap();
    let token = run
        .store
        .employee_session(&run.admin, employee.id)
        .await
        .unwrap();
    let other = run.store.authenticate(&token).await.unwrap();
    assert!(run.store.issue_publication(&other, run.task).await.is_err());
    assert!(
        run.store
            .propose_issue(&other, run.task, request(&run))
            .await
            .is_err()
    );
    let mut stale = request(&run);
    stale.revision += 1;
    assert!(
        run.store
            .propose_issue(&run.admin, run.task, stale)
            .await
            .is_err()
    );
    let mut wrong = request(&run);
    wrong.connection = Uuid::new_v4();
    assert!(
        run.store
            .propose_issue(&run.admin, run.task, wrong)
            .await
            .is_err()
    );
    let lease = run.store.claim_live().await.unwrap().unwrap();
    assert!(
        run.store
            .issue_publication(&run.admin, run.task)
            .await
            .unwrap()
            .choices
            .is_empty()
    );
    assert!(
        run.store
            .propose_issue(&run.admin, run.task, request(&run))
            .await
            .is_err()
    );
    let plan = run.store.plan_live(&lease).await.unwrap();
    assert!(
        plan.tools
            .iter()
            .all(|tool| tool.grant.capability != CAPABILITY)
    );
    let effect = issue_create::proposal(
        Uuid::new_v4(),
        run.connection,
        "example/desk".into(),
        "29".into(),
        TITLE.into(),
        BODY.into(),
    )
    .unwrap();
    assert!(run.store.propose(&lease, effect).await.is_err());
    assert!(site.lock().unwrap().sent.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn disconnected_repository_during_preflight_cannot_receive_a_write(pool: sqlx::PgPool) {
    let (run, site) = setup(pool).await;
    run.store
        .propose_issue(&run.admin, run.task, request(&run))
        .await
        .unwrap();
    approve(&run).await;
    site.lock().unwrap().revoke = Some((run.store.clone(), run.admin.clone(), run.connection));
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(site.lock().unwrap().sent.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn changed_repository_or_posting_account_cannot_receive_the_issue(pool: sqlx::PgPool) {
    let (run, site) = setup(pool).await;
    let seat = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .task
        .seat_id;
    for problem in ["wrong-user", "moved", "archived"] {
        let task = if problem == "wrong-user" {
            run.task
        } else {
            run.store
                .submit(&run.admin, seat, "Another request", json!({}), problem)
                .await
                .unwrap()
                .id
        };
        run.store
            .propose_issue(&run.admin, task, request(&run))
            .await
            .unwrap();
        let pending = run
            .store
            .detail(&run.admin, task)
            .await
            .unwrap()
            .review
            .unwrap();
        run.store
            .approve(&run.admin, pending.id, &pending.digest)
            .await
            .unwrap();
        site.lock().unwrap().problem = problem;
        assert_eq!(run.step().await, Step::Held { task_id: task });
        assert!(site.lock().unwrap().sent.is_empty());
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn withdrawn_posting_grant_invalidates_a_pending_review(pool: sqlx::PgPool) {
    let (run, site) = setup(pool).await;
    run.store
        .propose_issue(&run.admin, run.task, request(&run))
        .await
        .unwrap();
    let pending = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .review
        .unwrap();
    sqlx::query(
        "UPDATE eligible_bindings SET enabled=false WHERE connection_id=$1 AND capability=$2",
    )
    .bind(run.connection)
    .bind(CAPABILITY)
    .execute(run.store.postgres())
    .await
    .unwrap();
    assert!(
        run.store
            .approve(&run.admin, pending.id, &pending.digest)
            .await
            .is_err()
    );
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .review
            .is_none()
    );
    assert!(
        run.store
            .decisions(&run.admin, Default::default())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    let state = run
        .store
        .issue_publication(&run.admin, run.task)
        .await
        .unwrap();
    assert!(state.published.is_none() && state.choices.is_empty());
    let mut withdrawal = state.pending.unwrap();
    assert_eq!(withdrawal.id, pending.id);
    assert!(!serde_json::to_string(&withdrawal).unwrap().contains(TITLE));
    withdrawal.digest = "different".into();
    assert!(
        run.store
            .decline_issue(&run.admin, run.task, withdrawal)
            .await
            .is_err()
    );
    let current = run
        .store
        .issue_publication(&run.admin, run.task)
        .await
        .unwrap();
    run.store
        .decline_issue(&run.admin, run.task, current.pending.unwrap())
        .await
        .unwrap();
    let task = run.store.detail(&run.admin, run.task).await.unwrap().task;
    assert_eq!((task.state.as_str(), task.revision), ("queued", 2));
    assert!(
        run.store
            .approve(&run.admin, pending.id, &pending.digest)
            .await
            .is_err()
    );
    assert!(site.lock().unwrap().sent.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_decline_racing_approval_applies_only_to_the_unposted_issue(pool: sqlx::PgPool) {
    let (run, site) = setup(pool).await;
    run.store
        .propose_issue(&run.admin, run.task, request(&run))
        .await
        .unwrap();
    let pending = run
        .store
        .issue_publication(&run.admin, run.task)
        .await
        .unwrap()
        .pending
        .unwrap();
    let stale = run
        .store
        .issue_publication(&run.admin, run.task)
        .await
        .unwrap()
        .pending
        .unwrap();
    let (approval, decline) = tokio::join!(
        run.store.approve(&run.admin, stale.id, &stale.digest),
        run.store.decline_issue(&run.admin, run.task, pending)
    );
    assert_ne!(approval.is_ok(), decline.is_ok());
    assert!(site.lock().unwrap().sent.is_empty());
    if approval.is_ok() {
        assert!(
            run.store
                .decline_issue(&run.admin, run.task, stale)
                .await
                .is_err()
        );
        assert_eq!(run.verified().await["issue_id"], "671");
        assert_eq!(site.lock().unwrap().sent.len(), 1);
    } else {
        assert!(
            run.store
                .propose_issue(&run.admin, run.task, request(&run))
                .await
                .is_err()
        );
        let mut fresh = request(&run);
        fresh.revision = 2;
        run.store
            .propose_issue(&run.admin, run.task, fresh)
            .await
            .unwrap();
        assert!(
            run.store
                .approve(&run.admin, stale.id, &stale.digest)
                .await
                .is_err()
        );
        assert!(
            run.store
                .decline_issue(&run.admin, run.task, stale)
                .await
                .is_err()
        );
        assert!(run.store.claim_live().await.unwrap().is_none());
        assert!(site.lock().unwrap().sent.is_empty());
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn altered_readback_is_uncertain_and_issue_does_not_become_authoritative(pool: sqlx::PgPool) {
    let (run, site) = setup(pool).await;
    run.store
        .propose_issue(&run.admin, run.task, request(&run))
        .await
        .unwrap();
    let link = Track {
        revision: 1,
        connection: run.connection,
        resource: "7".into(),
        confirm_upstream_id: None,
    };
    assert!(
        run.store
            .link_tracker(&run.admin, run.task, link)
            .await
            .is_err()
    );
    approve(&run).await;
    site.lock().unwrap().problem = "retitled";
    assert!(matches!(run.step().await, Step::Reconciliation { .. }));
    let state = run
        .store
        .issue_publication(&run.admin, run.task)
        .await
        .unwrap();
    assert!(state.choices.is_empty() && state.published.is_none());
    assert_eq!(site.lock().unwrap().sent.len(), 1);
}
