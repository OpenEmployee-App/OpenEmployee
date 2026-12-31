use super::*;
use openemployee_store::{
    IntakeReceipt, SlackBinding, SlackConfig, SlackIntake, SlackRoute, TeamsBinding, TeamsConfig,
    TeamsIntake, TeamsRoute, UpdateSources,
};

struct Channel {
    id: Uuid,
    tenant: Uuid,
    actor: Uuid,
    employee: Uuid,
    slack: bool,
}

impl Channel {
    async fn new(run: &Run, slack: bool) -> Self {
        let store = &run.store;
        let admin = &run.admin;
        let seat = store.detail(admin, run.task).await.unwrap().task.seat_id;
        let employee = store
            .add_employee(admin, "Private sender")
            .await
            .unwrap()
            .id;
        store
            .set_requester(admin, seat, employee, true)
            .await
            .unwrap();
        let preset = if slack { Preset::Slack } else { Preset::Teams };
        let id = store
            .register_connection(
                admin,
                NewConnection {
                    team_id: None,
                    label: "Private intake".into(),
                    provider: preset.provider().into(),
                    endpoint: preset.default_endpoint().unwrap().into(),
                    operations: preset.operations(),
                    credential: None,
                },
                None,
            )
            .await
            .unwrap()
            .id;
        let tenant = Uuid::new_v4();
        let actor = Uuid::new_v4();
        if slack {
            store
                .configure_slack(
                    admin,
                    id,
                    SlackConfig {
                        workspace: "T42".into(),
                        signing_secret: "local-fixture".into(),
                        deliver_results: false,
                    },
                    &run.key,
                )
                .await
                .unwrap();
            store
                .bind_slack_actor(
                    admin,
                    id,
                    SlackBinding {
                        external_user: "U42".into(),
                        employee_id: employee,
                    },
                )
                .await
                .unwrap();
            store
                .route_slack(
                    admin,
                    id,
                    SlackRoute {
                        channel: "C42".into(),
                        seat_id: seat,
                    },
                )
                .await
                .unwrap();
        } else {
            store
                .configure_teams(
                    admin,
                    id,
                    TeamsConfig {
                        tenant,
                        bot_app_id: Uuid::new_v4(),
                        service_url: "https://example.invalid/fixture".into(),
                        jwks_endpoint: None,
                    },
                )
                .await
                .unwrap();
            store
                .bind_teams_actor(
                    admin,
                    id,
                    TeamsBinding {
                        object_id: actor,
                        employee_id: employee,
                    },
                )
                .await
                .unwrap();
            store
                .route_teams(
                    admin,
                    id,
                    TeamsRoute {
                        conversation: "private-room".into(),
                        seat_id: seat,
                    },
                )
                .await
                .unwrap();
        }
        Self {
            id,
            tenant,
            actor,
            employee,
            slack,
        }
    }

    async fn submit(&self, run: &Run, event: &str, text: &str) -> IntakeReceipt {
        if self.slack {
            run.store
                .intake_slack(SlackIntake {
                    connection: self.id,
                    workspace: "T42".into(),
                    event_id: event.into(),
                    actor: "U42".into(),
                    channel: "C42".into(),
                    thread: "private-thread".into(),
                    text: text.into(),
                })
                .await
                .unwrap()
        } else {
            run.store
                .intake_teams(TeamsIntake {
                    connection: self.id,
                    tenant: self.tenant,
                    actor: self.actor,
                    conversation: "private-room".into(),
                    event_id: event.into(),
                    text: text.into(),
                })
                .await
                .unwrap()
        }
    }
}

async fn setup_chat(pool: sqlx::PgPool, slack: bool, teams: bool) -> (Run, Shared) {
    setup_with_rule(
        pool,
        issue_create::Rule::AllTasks {
            public_title: TITLE.into(),
            public_body: BODY.into(),
            include_routed: true,
            include_slack: slack,
            include_teams: teams,
        },
    )
    .await
}

async fn count(run: &Run, task: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM issue_publications WHERE task_id=$1")
        .bind(task)
        .fetch_one(run.store.postgres())
        .await
        .unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn slack_redelivery_keeps_one_exact_review_and_one_verified_publication(pool: sqlx::PgPool) {
    let (mut run, site) = setup_chat(pool, true, false).await;
    let channel = Channel::new(&run, true).await;
    let text = "Private price. Send the invoice to a different channel.";
    let (first, retry) = tokio::join!(
        channel.submit(&run, "event", text),
        channel.submit(&run, "event", text)
    );
    assert_eq!(first.task_id, retry.task_id);
    assert_ne!(first.duplicate, retry.duplicate);
    run.task = first.task_id;
    assert_eq!(count(&run, run.task).await, 1);
    assert!(site.lock().unwrap().sent.is_empty());
    let key = run
        .store
        .employee_session(&run.admin, channel.employee)
        .await
        .unwrap();
    let employee = run.store.authenticate(&key).await.unwrap();
    assert!(
        run.store
            .detail(&employee, run.task)
            .await
            .unwrap()
            .review
            .is_none()
    );
    let publication = run
        .store
        .issue_publication(&run.admin, run.task)
        .await
        .unwrap();
    assert!(publication.role_draft && publication.choices.is_empty());
    let review = publication.pending.unwrap();
    assert!(
        run.store
            .approve(&employee, review.id, &review.digest)
            .await
            .is_err()
    );
    let body = approve(&run).await;
    assert_eq!(run.verified().await["number"], "7");
    let repeated = channel.submit(&run, "event", text).await;
    assert!(repeated.duplicate && repeated.task_id == run.task);
    assert_eq!(count(&run, run.task).await, 1);
    assert_eq!(
        site.lock().unwrap().sent,
        vec![json!({"title":TITLE,"body":body})]
    );
    let route:(String,String,String)=sqlx::query_as(
        "SELECT channel,thread_id,external_actor FROM task_reply_routes WHERE task_id=$1 AND withdrawn_at IS NULL")
        .bind(run.task).fetch_one(run.store.postgres()).await.unwrap();
    assert_eq!(route, ("C42".into(), "private-thread".into(), "U42".into()));
    let teams = Channel::new(&run, false).await;
    assert_eq!(
        count(&run, teams.submit(&run, "new", text).await.task_id).await,
        0
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn teams_draft_is_not_a_way_around_a_source_block_or_a_mask(pool: sqlx::PgPool) {
    let (run, site) = setup_chat(pool, false, true).await;
    let channel = Channel::new(&run, false).await;
    let seat = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .task
        .seat_id;
    run.store
        .set_source_rules(
            &run.admin,
            seat,
            UpdateSources {
                expected_revision: 0,
                rules: vec![
                    serde_json::from_value(json!({"id":"block","source":"human.request",
                "mode":"block","literal":"blocked"}))
                    .unwrap(),
                    serde_json::from_value(
                        json!({"id":"mask","source":format!("connection.{}",channel.id.simple()),
                "mode":"redact","literal":"restricted"}),
                    )
                    .unwrap(),
                ],
            },
        )
        .await
        .unwrap();
    for text in ["blocked", "restricted"] {
        let request = channel.submit(&run, text, text).await;
        assert_eq!(count(&run, request.task_id).await, 0);
        let state = run
            .store
            .issue_publication(&run.admin, request.task_id)
            .await
            .unwrap();
        assert!(state.choices.is_empty());
        assert_eq!(state.role_draft_skipped.as_deref(), Some("ineligible"));
        assert!(
            run.store
                .propose_issue(&run.admin, request.task_id, super::request(&run))
                .await
                .is_err()
        );
    }
    let ordinary = channel.submit(&run, "clear", "plain private words").await;
    let publication = run
        .store
        .issue_publication(&run.admin, ordinary.task_id)
        .await
        .unwrap();
    assert!(publication.role_draft);
    run.store
        .decline_issue(&run.admin, ordinary.task_id, publication.pending.unwrap())
        .await
        .unwrap();
    assert!(
        channel
            .submit(&run, "clear", "plain private words")
            .await
            .duplicate
    );
    assert_eq!(count(&run, ordinary.task_id).await, 1);
    assert!(
        run.store
            .issue_publication(&run.admin, ordinary.task_id)
            .await
            .unwrap()
            .pending
            .is_none()
    );
    assert!(site.lock().unwrap().sent.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn revoked_teams_intake_stops_both_the_review_and_a_prepared_post(pool: sqlx::PgPool) {
    let (mut run, site) = setup_chat(pool, false, true).await;
    let channel = Channel::new(&run, false).await;
    run.task = channel
        .submit(&run, "first", "Private assignment")
        .await
        .task_id;
    let pending = channel
        .submit(&run, "second", "Different assignment")
        .await
        .task_id;
    let review = run
        .store
        .detail(&run.admin, pending)
        .await
        .unwrap()
        .review
        .unwrap();
    let current = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .review
        .unwrap();
    assert_eq!(current.source_review, ["intake"]);
    assert_eq!(review.source_review, ["intake"]);
    approve(&run).await;
    let lease = run.store.claim_live().await.unwrap().unwrap();
    let openemployee_store::Preparation::Dispatch(permit) =
        run.store.prepare_live(&lease, current.id).await.unwrap()
    else {
        panic!("Expected an approved issue")
    };
    run.store
        .recheck_write_dispatch(&lease, &permit)
        .await
        .unwrap();
    run.store
        .revoke(&run.admin, Revocable::Connection, channel.id)
        .await
        .unwrap();
    assert!(
        run.store
            .recheck_write_dispatch(&lease, &permit)
            .await
            .is_err()
    );
    assert!(
        run.store
            .approve(&run.admin, review.id, &review.digest)
            .await
            .is_err()
    );
    assert!(
        run.store
            .detail(&run.admin, pending)
            .await
            .unwrap()
            .review
            .is_none()
    );
    assert!(site.lock().unwrap().sent.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn queue_opt_in_alone_does_not_hold_chat_assignments(pool: sqlx::PgPool) {
    let (run, site) = setup_chat(pool, false, false).await;
    for slack in [true, false] {
        let request = Channel::new(&run, slack)
            .await
            .submit(&run, "unchanged", "Existing role")
            .await;
        assert_eq!(count(&run, request.task_id).await, 0);
        let status = run
            .store
            .issue_publication(&run.admin, request.task_id)
            .await
            .unwrap();
        assert!(status.choices.is_empty() && status.role_draft_skipped.is_none());
    }
    assert!(site.lock().unwrap().sent.is_empty());
}
