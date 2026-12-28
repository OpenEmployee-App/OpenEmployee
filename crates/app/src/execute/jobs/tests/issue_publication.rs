use super::*;
use axum::{extract::State, http::StatusCode};
use openemployee_domain::presets::issue_comment::CAPABILITY;
use openemployee_store::{Track, TrackerBinding};

const MESSAGE: &str = "The revised delivery date is Friday.\nPlease review the open dependency.";
const REPO: &str = "/repos/example/desk";
type Shared = Arc<Mutex<Site>>;

#[derive(Default)]
struct Site {
    problem: &'static str,
    sent: Vec<Value>,
    item: Option<Value>,
    body_reads: usize,
    revoke: Option<(Store, Human, Uuid)>,
}

fn repo(headers: &HeaderMap) -> String {
    authenticated_call(headers);
    format!("http://{}{REPO}", headers["host"].to_str().unwrap())
}

async fn issue(State(s): State<Shared>, headers: HeaderMap) -> Json<Value> {
    let base = repo(&headers);
    let mut data = json!({"id":671,"state":"open","locked":false,"title":"Release",
        "repository_url":base,"url":format!("{base}/issues/7"),"number":7,
        "assignees":[{"login":"colleague"}]});
    let (problem, revoke) = {
        let mut site = s.lock().unwrap();
        (site.problem, site.revoke.take())
    };
    if let Some((store, human, connection)) = revoke {
        store
            .revoke(
                &human,
                openemployee_store::Revocable::Connection,
                connection,
            )
            .await
            .unwrap();
    }
    match problem {
        "moved" => data["id"] = json!(672),
        "renumbered" => data["number"] = json!(8),
        "transferred" => data["assignees"][0]["login"] = json!("other"),
        "pull" => data["pull_request"] = json!({"url":"other"}),
        "locked" => data["locked"] = json!(true),
        _ => {}
    }
    Json(data)
}

async fn publish(
    State(s): State<Shared>,
    headers: HeaderMap,
    Json(data): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let base = repo(&headers);
    let mut site = s.lock().unwrap();
    site.sent.push(data.clone());
    let item = json!({"id":983,"issue_url":format!("{base}/issues/7"),
        "url":format!("{base}/issues/comments/983"),"user":{"id":29},
        "body":data["body"],"private":"not a receipt"});
    if site.problem == "refused" {
        return (StatusCode::FORBIDDEN, Json(item));
    }
    site.item = Some(item.clone());
    if site.problem == "lost" {
        return (StatusCode::BAD_GATEWAY, Json(json!({})));
    }
    (StatusCode::CREATED, Json(item))
}

async fn user(State(s): State<Shared>, headers: HeaderMap) -> Json<Value> {
    authenticated_call(&headers);
    let id = if s.lock().unwrap().problem == "wrong-user" {
        30
    } else {
        29
    };
    Json(json!({"id":id}))
}

async fn list(
    State(s): State<Shared>,
    uri: axum::extract::OriginalUri,
    headers: HeaderMap,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    authenticated_call(&headers);
    assert_eq!(uri.query(), Some("per_page=100"));
    let site = s.lock().unwrap();
    let mut item = site.item.clone().unwrap();
    match site.problem {
        "duplicate" => return Json(json!([item, item])).into_response(),
        "unrelated" => item["user"]["id"] = json!(30),
        "other-issue" => item["issue_url"] = json!("not this issue"),
        "plain" => item["body"] = json!(MESSAGE),
        "missing" => return Json(json!([])).into_response(),
        "partial" => return (StatusCode::PARTIAL_CONTENT, Json(json!([item]))).into_response(),
        "paged" => {
            return (
                [("link", "<https://example.invalid/>; rel=next")],
                Json(json!([item])),
            )
                .into_response();
        }
        _ => {}
    }
    Json(json!([{"body":"Somebody else's reply"},item])).into_response()
}

async fn direct(State(s): State<Shared>, headers: HeaderMap) -> Json<Value> {
    authenticated_call(&headers);
    let mut site = s.lock().unwrap();
    site.body_reads += 1;
    let mut item = site.item.clone().unwrap();
    if site.problem == "edited" {
        item["body"] = json!("Different");
    }
    Json(item)
}

async fn setup(pool: sqlx::PgPool) -> (Run, Shared) {
    let site = Shared::default();
    let app = Router::new()
        .route("/user", get(user))
        .route("/repos/example/desk/issues/7", get(issue))
        .route(
            "/repos/example/desk/issues/7/comments",
            get(list).post(publish),
        )
        .route("/repos/example/desk/issues/comments/983", get(direct))
        .with_state(site.clone());
    let mut role: RolePack = serde_json::from_str(include_str!(
        "../../../../../../fixtures/roles/operations.json"
    ))
    .unwrap();
    role.capabilities = vec!["tracker.issue.read".into(), CAPABILITY.into()];
    let run=Run::start(pool,app,Preset::GithubIssues,REPO,&serde_json::to_string(&role).unwrap(),"7",
        json!([{"capability":CAPABILITY,"resource":"7","arguments":{"body":MESSAGE,"repository":"example/desk","issue_id":"671","author_id":"29"}}])).await;
    (run, site)
}

async fn arrange(pool: sqlx::PgPool) -> (Run, Shared) {
    arrange_with_first_observation(pool, "").await
}

async fn arrange_with_first_observation(
    pool: sqlx::PgPool,
    problem: &'static str,
) -> (Run, Shared) {
    let (run, site) = setup(pool).await;
    site.lock().unwrap().problem = problem;
    let task = run.store.detail(&run.admin, run.task).await.unwrap().task;
    run.store
        .bind_tracker_assignee(
            &run.admin,
            run.connection,
            TrackerBinding {
                external_actor: "colleague".into(),
                seat_id: task.seat_id,
            },
        )
        .await
        .unwrap();
    run.store
        .link_tracker(
            &run.admin,
            run.task,
            Track {
                confirm_upstream_id: None,
                connection: run.connection,
                resource: "7".into(),
                revision: task.revision,
            },
        )
        .await
        .unwrap();
    run.runtime
        .track(&run.store, run.task, Some(&run.key))
        .await
        .unwrap();
    assert!(
        run.store
            .tracker_health(&run.admin, run.task)
            .await
            .unwrap()
            .unwrap()
            .fresh
    );
    (run, site)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn publishes_only_the_reviewed_comment_and_minimizes_the_receipt(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    assert_eq!(
        run.step().await,
        Step::AwaitingApproval { task_id: run.task }
    );
    let review = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .review
        .unwrap();
    let body = review.effect.arguments["body"].as_str().unwrap();
    assert!(body.starts_with(&format!("{MESSAGE}\n\n<!-- openemployee-comment:")));
    assert!(site.lock().unwrap().sent.is_empty());
    run.store
        .approve(&run.admin, review.id, &review.digest)
        .await
        .unwrap();
    assert_eq!(
        run.verified().await,
        json!({"operation":CAPABILITY,"repository":"example/desk","number":"7","author_id":"29","issue_id":"671","comment_id":"983","body_sha256":openemployee_domain::sha256(body.as_bytes())})
    );
    run.finish().await;
    let s = site.lock().unwrap();
    assert_eq!(s.sent, vec![json!({"body":body})]);
    assert_eq!(s.body_reads, 1);
}

// The public API does not relink a task. Simulate an administrator migrating
// just the current grants and tracker mapping to a new registration.
async fn replace_connection(run: &Run) -> Uuid {
    let (team_id, endpoint): (Uuid, String) =
        sqlx::query_as("SELECT team_id,endpoint FROM connections WHERE id=$1")
            .bind(run.connection)
            .fetch_one(run.store.postgres())
            .await
            .unwrap();
    let replacement = run
        .store
        .register_connection(
            &run.admin,
            NewConnection {
                label: "Replacement tracker".into(),
                team_id: Some(team_id),
                provider: Preset::GithubIssues.provider().into(),
                endpoint,
                credential: Some(TOKEN.into()),
                operations: Preset::GithubIssues.operations(),
            },
            Some(&run.key),
        )
        .await
        .unwrap()
        .id;
    let mut tx = run.store.postgres().begin().await.unwrap();
    let moved = sqlx::query(
        "WITH moved AS (
             UPDATE eligible_bindings SET connection_id=$2,
                 grant_spec=jsonb_set(grant_spec,'{connection}',to_jsonb($2::uuid))
             WHERE connection_id=$1 AND enabled RETURNING id,grant_spec
         ) UPDATE grants g SET grant_spec=m.grant_spec FROM moved m
             WHERE g.binding_id=m.id AND g.revoked_at IS NULL",
    )
    .bind(run.connection)
    .bind(replacement)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(moved.rows_affected(), 2);
    sqlx::query("UPDATE tracker_assignees SET connection_id=$2 WHERE connection_id=$1")
        .bind(run.connection)
        .bind(replacement)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE tracker_links SET connection_id=$2,revision=revision+1,
             synced_at=NULL,next_sync_at=clock_timestamp() WHERE task_id=$1",
    )
    .bind(run.task)
    .bind(replacement)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    replacement
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn replacing_the_connection_does_not_restore_a_published_comment_slot(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool.clone()).await;
    run.approve().await;
    let receipt = run.verified().await;
    let next = replace_connection(&run).await;
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    run.runtime
        .track(&restarted, run.task, Some(&run.key))
        .await
        .unwrap();
    let lease = restarted.claim_live().await.unwrap().unwrap();
    let plan = restarted.plan_live(&lease).await.unwrap();
    assert!(
        plan.tools
            .iter()
            .any(|t| t.grant.capability == "tracker.issue.read" && t.grant.connection == next)
    );
    assert!(plan.observations.is_empty());
    assert!(!plan.tools.iter().any(|t| t.grant.capability == CAPABILITY));

    // The broker must also refuse a fresh draft supplied without tool discovery.
    let mut second: openemployee_domain::Effect = serde_json::from_value(
        sqlx::query_scalar(
            "SELECT p.effect FROM proposals p JOIN attempts a ON a.proposal_id=p.id
             JOIN receipts r ON r.attempt_id=a.id WHERE p.task_id=$1 AND p.state='verified'
               AND a.connection=$2 AND r.verified AND r.evidence=$3",
        )
        .bind(run.task)
        .bind(run.connection)
        .bind(&receipt)
        .fetch_one(&pool)
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(second.target.connection, run.connection);
    second.target.connection = next;
    second
        .arguments
        .insert("body".into(), json!("Another update"));
    let proposal = restarted.propose(&lease, second).await.unwrap();
    assert!(matches!(
        restarted.prepare_live(&lease, proposal).await,
        Err(openemployee_store::Error::Conflict(
            "this task has already published a comment"
        ))
    ));
    assert_eq!(site.lock().unwrap().sent.len(), 1);
}

// Recreate the state left by the populated schema-149 migration test with
// real, broker-approved work and a loopback issue service.
async fn legacy_link(run: &Run) -> Track {
    sqlx::query(
        "UPDATE tracker_links SET requires_identity_review=true,upstream_id=NULL,
        suspended=true,synced_at=NULL,revision=revision+1,next_sync_at=clock_timestamp()
        WHERE task_id=$1",
    )
    .bind(run.task)
    .execute(run.store.postgres())
    .await
    .unwrap();
    let task = run.store.detail(&run.admin, run.task).await.unwrap().task;
    Track {
        revision: task.revision,
        connection: run.connection,
        resource: "7".into(),
        confirm_upstream_id: Some("671".into()),
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn legacy_approval_cannot_dispatch_on_the_first_post_upgrade_poll(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool.clone()).await;
    run.approve().await;
    let old: Uuid = sqlx::query_scalar(
        "SELECT p.id FROM proposals p JOIN approvals a ON a.proposal_id=p.id
        WHERE p.task_id=$1 AND p.state='proposed'",
    )
    .bind(run.task)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut confirmation = legacy_link(&run).await;
    site.lock().unwrap().problem = "moved";
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    assert!(restarted.due_trackers().await.unwrap().is_empty());
    assert!(restarted.claim_tracker(run.task).await.unwrap().is_none());
    assert!(restarted.claim_live().await.unwrap().is_none());
    confirmation.confirm_upstream_id = Some("OPS-7".into());
    assert!(
        restarted
            .link_tracker(&run.admin, run.task, confirmation)
            .await
            .is_err()
    );
    let task = restarted.detail(&run.admin, run.task).await.unwrap().task;
    let confirm = |revision| Track {
        revision,
        connection: run.connection,
        resource: "7".into(),
        confirm_upstream_id: Some("671".into()),
    };
    assert!(
        restarted
            .link_tracker(&run.admin, run.task, confirm(task.revision - 1))
            .await
            .is_err()
    );
    restarted
        .link_tracker(&run.admin, run.task, confirm(task.revision))
        .await
        .unwrap();
    assert!(restarted.claim_live().await.unwrap().is_none());
    let state: String = sqlx::query_scalar("SELECT state FROM proposals WHERE id=$1")
        .bind(old)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "rejected");
    run.runtime
        .track(&restarted, run.task, Some(&run.key))
        .await
        .unwrap();
    let link = restarted
        .tracker_health(&run.admin, run.task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(link.upstream_id.as_deref(), Some("671"));
    assert_eq!(link.last_failure.as_deref(), Some("issue_identity_changed"));
    assert!(!link.fresh && !link.requires_identity_review);
    assert!(restarted.claim_live().await.unwrap().is_none());
    site.lock().unwrap().problem = "";
    sqlx::query("UPDATE tracker_links SET next_sync_at=clock_timestamp() WHERE task_id=$1")
        .bind(run.task)
        .execute(&pool)
        .await
        .unwrap();
    run.runtime
        .track(&restarted, run.task, Some(&run.key))
        .await
        .unwrap();
    let lease = restarted.claim_live().await.unwrap().unwrap();
    assert!(restarted.pending_proposal(&lease).await.unwrap().is_none());
    assert!(restarted.prepare_live(&lease, old).await.is_err());
    assert!(site.lock().unwrap().sent.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn after_a_lost_response_recovery_reads_without_reposting(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool.clone()).await;
    run.approve().await;
    site.lock().unwrap().problem = "lost";
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("lost reply")
    };
    assert_eq!(run.step().await, Step::Idle);
    let confirm = legacy_link(&run).await;
    assert!(
        run.store
            .link_tracker(&run.admin, run.task, confirm)
            .await
            .is_err()
    );
    let restarted = Store::from_pool(pool).await.unwrap();
    let reconcile = || {
        run.runtime
            .reconcile(&restarted, &run.admin, attempt_id, Some(&run.key))
    };
    for problem in [
        "wrong-user",
        "moved",
        "missing",
        "partial",
        "paged",
        "plain",
        "unrelated",
        "other-issue",
        "duplicate",
        "edited",
    ] {
        site.lock().unwrap().problem = problem;
        assert!(!reconcile().await.unwrap(), "{problem}");
    }
    site.lock().unwrap().problem = "";
    assert!(reconcile().await.unwrap());
    assert_eq!(run.receipt(attempt_id).await["comment_id"], "983");
    let recovered = restarted.detail(&run.admin, run.task).await.unwrap().task;
    restarted
        .link_tracker(
            &run.admin,
            run.task,
            Track {
                revision: recovered.revision,
                connection: run.connection,
                resource: "7".into(),
                confirm_upstream_id: Some("671".into()),
            },
        )
        .await
        .unwrap();
    run.runtime
        .track(&restarted, run.task, Some(&run.key))
        .await
        .unwrap();
    let lease = restarted.claim_live().await.unwrap().unwrap();
    let plan = restarted.plan_live(&lease).await.unwrap();
    assert!(!plan.tools.iter().any(|t| t.grant.capability == CAPABILITY));
    assert_eq!(plan.observations.len(), 1);
    assert_eq!(plan.observations[0].attempt_id, attempt_id);
    let mut second = plan.observations[0].effect.0.clone();
    second
        .arguments
        .insert("body".into(), json!("A second update"));
    let proposed = restarted.propose(&lease, second).await.unwrap();
    assert!(restarted.prepare_live(&lease, proposed).await.is_err());
    assert_eq!(site.lock().unwrap().sent.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn unlinked_work_never_offers_the_comment_tool(pool: sqlx::PgPool) {
    let (run, site) = setup(pool).await;
    let lease = run.store.claim_live().await.unwrap().unwrap();
    let plan = run.store.plan_live(&lease).await.unwrap();
    assert!(plan.tools.iter().all(|t| t.grant.capability != CAPABILITY));
    assert!(site.lock().unwrap().sent.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn the_comment_grant_must_identify_the_linked_issue_before_review(pool: sqlx::PgPool) {
    let (run, site) = arrange_with_first_observation(pool, "moved").await;
    let health = run
        .store
        .tracker_health(&run.admin, run.task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(health.upstream_id.as_deref(), Some("672"));
    let lease = run.store.claim_live().await.unwrap().unwrap();
    let plan = run.store.plan_live(&lease).await.unwrap();
    assert!(plan.tools.iter().all(|t| t.grant.capability != CAPABILITY));
    let effect = openemployee_domain::Effect {
        capability: CAPABILITY.into(),
        target: openemployee_domain::Target {
            connection: run.connection,
            resource: "7".into(),
        },
        arguments: serde_json::from_value(json!({
            "body":MESSAGE, "repository":"example/desk", "issue_id":"671", "author_id":"29"
        }))
        .unwrap(),
    };
    let proposed = run.store.propose(&lease, effect).await.unwrap();
    assert!(run.store.prepare_live(&lease, proposed).await.is_err());
    assert!(
        run.store
            .decisions(&run.admin, Default::default())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert!(site.lock().unwrap().sent.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn no_post_after_connection_revocation_in_preflight(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    run.approve().await;
    site.lock().unwrap().revoke = Some((run.store.clone(), run.admin.clone(), run.connection));
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(site.lock().unwrap().sent.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn stale_assignment_cannot_be_approved_without_a_fresh_poll(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool.clone()).await;
    assert_eq!(
        run.step().await,
        Step::AwaitingApproval { task_id: run.task }
    );
    let review = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .review
        .unwrap();
    assert!(review.github_comment);
    sqlx::query("UPDATE tracker_links SET synced_at=clock_timestamp()-interval '2 minutes',next_sync_at=clock_timestamp() WHERE task_id=$1")
        .bind(run.task).execute(&pool).await.unwrap();
    assert!(
        run.store
            .approve(&run.admin, review.id, &review.digest)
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
    run.runtime
        .track(&run.store, run.task, Some(&run.key))
        .await
        .unwrap();
    assert_eq!(
        run.store
            .decisions(&run.admin, Default::default())
            .await
            .unwrap()
            .items
            .len(),
        1
    );
    run.store
        .approve(&run.admin, review.id, &review.digest)
        .await
        .unwrap();
    assert!(site.lock().unwrap().sent.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn no_post_when_account_or_assignment_preconditions_change(pool: sqlx::PgPool) {
    use openemployee_store::{Preparation, ProviderResult};
    let (run, site) = arrange(pool).await;
    run.approve().await;
    let lease = run.store.claim_live().await.unwrap().unwrap();
    let id = run.store.pending_proposal(&lease).await.unwrap().unwrap();
    let Preparation::Dispatch(permit) = run.store.prepare_live(&lease, id).await.unwrap() else {
        panic!("approved comment did not reach preflight");
    };
    for problem in [
        "wrong-user",
        "transferred",
        "locked",
        "moved",
        "renumbered",
        "pull",
    ] {
        site.lock().unwrap().problem = problem;
        let result = run
            .runtime
            .exchange(&run.store, &lease, &permit, Some(&run.key))
            .await;
        assert!(matches!(result, ProviderResult::NotDispatched), "{problem}");
    }
    assert!(site.lock().unwrap().sent.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn an_explicit_refusal_cannot_turn_into_a_verified_comment(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    run.approve().await;
    site.lock().unwrap().problem = "refused";
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
    let site = site.lock().unwrap();
    assert_eq!(site.sent.len(), 1);
    assert!(site.item.is_none());
    assert_eq!(site.body_reads, 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_successful_create_is_not_enough_after_a_comment_edit(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool).await;
    run.approve().await;
    site.lock().unwrap().problem = "edited";
    assert!(matches!(run.step().await, Step::Reconciliation { .. }));
    assert_eq!(run.step().await, Step::Idle);
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
    let site = site.lock().unwrap();
    assert_eq!(site.sent.len(), 1);
    assert_eq!(site.body_reads, 1);
}
