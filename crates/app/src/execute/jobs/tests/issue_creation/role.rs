use super::*;
use openemployee_store::FollowUp;
use openemployee_store::routing::{Configure, Reference, Relationship, Request};

async fn queue_request(run: &Run) -> Request {
    let seat = seat(run).await;
    let expected_revision = sqlx::query_scalar("SELECT control_revision FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(run.store.postgres())
        .await
        .unwrap();
    run.store
        .configure_routing(
            &run.admin,
            seat,
            Configure {
                expected_revision,
                max_open: 2,
            },
        )
        .await
        .unwrap();
    let queue_id =
        sqlx::query_scalar("SELECT queue_id FROM current_queue_members WHERE seat_id=$1")
            .bind(seat)
            .fetch_one(run.store.postgres())
            .await
            .unwrap();
    Request {
        queue_id,
        title: "Private renewal".into(),
        instructions: "Do not send the private discount".into(),
        reference: Some(Reference {
            kind: Relationship::Customer,
            code: "private-client".into(),
        }),
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn preexisting_direct_rule_does_not_hold_queue_work(pool: sqlx::PgPool) {
    let (run, site) = automatic(pool).await;
    let request = queue_request(&run).await;
    let task = run
        .store
        .route_request(&run.admin, request, "old-request")
        .await
        .unwrap();
    assert_eq!(task.state, "queued");
    assert_eq!(drafts(&run, task.id).await, 0);
    let status = run
        .store
        .issue_publication(&run.admin, task.id)
        .await
        .unwrap();
    assert!(status.role_draft_skipped.is_none());
    assert_eq!(status.choices.len(), 1);
    assert!(site.lock().unwrap().sent.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn queue_retry_keeps_one_review_and_one_approved_public_issue(pool: sqlx::PgPool) {
    let (mut run, site) = setup_with_rule(
        pool,
        issue_create::Rule::AllTasks {
            public_title: TITLE.into(),
            public_body: BODY.into(),
            include_routed: true,
            include_slack: false,
            include_teams: false,
        },
    )
    .await;
    let request = queue_request(&run).await;
    let submit = || {
        run.store
            .route_request(&run.admin, request.clone(), "routed-issue")
    };
    let (first, second) = tokio::join!(submit(), submit());
    let task = first.unwrap();
    let duplicate = second.unwrap();
    assert_eq!(task.id, duplicate.id);
    assert_eq!(task.state, "waiting_approval");
    assert_eq!(duplicate.state, task.state);
    assert_eq!(drafts(&run, task.id).await, 1);
    assert_eq!(task.seat_id, seat(&run).await);
    let mut changed = request.clone();
    changed.instructions.push('!');
    assert!(
        run.store
            .route_request(&run.admin, changed, "routed-issue")
            .await
            .is_err()
    );
    assert!(run.store.claim_live().await.unwrap().is_none());
    run.task = task.id;
    let body = approve(&run).await;
    assert!(!body.to_lowercase().contains("private"));
    assert!(site.lock().unwrap().sent.is_empty());
    assert_eq!(run.verified().await["number"], "7");
    let retried = run
        .store
        .route_request(&run.admin, request, "routed-issue")
        .await
        .unwrap();
    assert_eq!(retried.id, task.id);
    assert_eq!(retried.seat_id, task.seat_id);
    assert_eq!(retried.state, "queued");
    assert_eq!(drafts(&run, task.id).await, 1);
    assert_eq!(
        site.lock().unwrap().sent,
        vec![json!({"title":TITLE,"body":body})]
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn delegated_and_already_linked_work_do_not_echo_back_to_the_repository(pool: sqlx::PgPool) {
    let (run, site) = automatic(pool).await;
    let (team_id, role, digest, primary, bindings): (Uuid, String, String, Uuid, Vec<Uuid>) =
        sqlx::query_as(
            "SELECT s.team_id,s.role,s.role_digest,s.primary_model,
          ARRAY(SELECT binding_id FROM grants WHERE seat_id=s.id) FROM seats s WHERE s.id=$1",
        )
        .bind(seat(&run).await)
        .fetch_one(run.store.postgres())
        .await
        .unwrap();
    let destination = run
        .store
        .deploy(
            &run.admin,
            Deploy {
                team_id,
                role,
                digest,
                primary,
                name: "Second coordinator".into(),
                mode: Mode::Supervised,
                bindings: bindings.into_iter().collect(),
                fallback: None,
                company_requests: false,
            },
        )
        .await
        .unwrap();
    let child = run
        .store
        .handoff(
            &run.admin,
            run.task,
            openemployee_store::Handoff {
                revision: 1,
                destination,
                title: "Private help".into(),
                shared_context: json!({"note":"Only for this helper"}),
                commitment_id: None,
            },
            "delegated",
        )
        .await
        .unwrap();
    assert_eq!(child.state, "queued");
    assert_eq!(drafts(&run, child.id).await, 0);
    let submit = || {
        run.store
            .submit(&run.admin, destination, "Direct work", json!({}), "direct")
    };
    let direct = submit().await.unwrap();
    let review = run
        .store
        .issue_publication(&run.admin, direct.id)
        .await
        .unwrap()
        .pending
        .unwrap();
    run.store
        .decline_issue(&run.admin, direct.id, review)
        .await
        .unwrap();
    let queued = submit().await.unwrap();
    run.store
        .link_tracker(
            &run.admin,
            direct.id,
            Track {
                revision: queued.revision,
                connection: run.connection,
                resource: "7".into(),
                confirm_upstream_id: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(submit().await.unwrap().id, direct.id);
    let linked = run
        .store
        .issue_publication(&run.admin, direct.id)
        .await
        .unwrap();
    assert!(linked.choices.is_empty() && linked.pending.is_none());
    assert_eq!(drafts(&run, direct.id).await, 1);
    assert!(site.lock().unwrap().sent.is_empty());
}

async fn automatic(pool: sqlx::PgPool) -> (Run, Shared) {
    setup_with_rule(
        pool,
        issue_create::Rule::AllTasks {
            public_title: TITLE.into(),
            public_body: BODY.into(),
            include_routed: false,
            include_slack: false,
            include_teams: false,
        },
    )
    .await
}

async fn seat(run: &Run) -> Uuid {
    run.store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .task
        .seat_id
}

async fn drafts(run: &Run, task: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM issue_publications WHERE task_id=$1")
        .bind(task)
        .fetch_one(run.store.postgres())
        .await
        .unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_skipped_draft_and_its_assignment_roll_back_together(pool: sqlx::PgPool) {
    let (run, site) = automatic(pool.clone()).await;
    let owner = seat(&run).await;
    let submit = || {
        run.store.submit(
            &run.admin,
            owner,
            "Check dispatch",
            json!({}),
            "retry-dispatch",
        )
    };
    sqlx::query(
        "UPDATE eligible_bindings SET enabled=false WHERE connection_id=$1 AND capability=$2",
    )
    .bind(run.connection)
    .bind(CAPABILITY)
    .execute(&pool)
    .await
    .unwrap();
    // Fail at COMMIT, after both intake and the skip history insert have run.
    sqlx::raw_sql(
        "CREATE FUNCTION fail_skipped_issue() RETURNS trigger AS $$
         BEGIN RAISE EXCEPTION 'fixture rejected skipped issue'; END;
         $$ LANGUAGE plpgsql;
         CREATE CONSTRAINT TRIGGER reject_skip AFTER INSERT ON history
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
         WHEN (NEW.event='issue.role_draft_skipped') EXECUTE FUNCTION fail_skipped_issue()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let error = submit().await.unwrap_err();
    assert!(
        matches!(error, openemployee_store::Error::Db(sqlx::Error::Database(ref e))
        if e.message() == "fixture rejected skipped issue")
    );
    let remains: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM tasks WHERE title='Check dispatch'),
                (SELECT count(*) FROM intake WHERE event_id='retry-dispatch'),
                (SELECT count(*) FROM history WHERE event='issue.role_draft_skipped')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(remains, (0, 0, 0));
    sqlx::query(
        "UPDATE eligible_bindings SET enabled=true WHERE connection_id=$1 AND capability=$2",
    )
    .bind(run.connection)
    .bind(CAPABILITY)
    .execute(&pool)
    .await
    .unwrap();
    let task = submit().await.unwrap();
    assert_eq!(task.state, "waiting_approval");
    assert_eq!(submit().await.unwrap().id, task.id);
    let status = run
        .store
        .issue_publication(&run.admin, task.id)
        .await
        .unwrap();
    assert!(status.role_draft && status.role_draft_skipped.is_none());
    assert_eq!(drafts(&run, task.id).await, 1);
    assert!(site.lock().unwrap().sent.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn public_role_text_needs_human_approval_and_does_not_close_the_request(pool: sqlx::PgPool) {
    let (run, site) = automatic(pool).await;
    let status = run
        .store
        .issue_publication(&run.admin, run.task)
        .await
        .unwrap();
    assert!(status.role_draft && status.pending.is_some() && status.choices.is_empty());
    let original = run.store.detail(&run.admin, run.task).await.unwrap();
    assert!(original.review.unwrap().role_draft);
    assert_eq!(original.task.state, "waiting_approval");
    assert!(run.store.claim_live().await.unwrap().is_none());
    let body = approve(&run).await;
    assert!(site.lock().unwrap().sent.is_empty());
    let proof = run.verified().await;
    assert_eq!(proof["number"], "7");
    let detail = run.store.detail(&run.admin, run.task).await.unwrap();
    assert_eq!(detail.task.state, "queued");
    assert_eq!(detail.task.title, original.task.title);
    assert_eq!(detail.task.seat_id, original.task.seat_id);
    assert_eq!(drafts(&run, run.task).await, 1);
    assert_eq!(
        site.lock().unwrap().sent,
        vec![json!({"title":TITLE,"body":body})]
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn concurrent_requests_decline_revision_and_follow_up_dont_redraft(pool: sqlx::PgPool) {
    let (run, site) = automatic(pool).await;
    let seat = seat(&run).await;
    let employee = run
        .store
        .add_employee(&run.admin, "Requester")
        .await
        .unwrap();
    run.store
        .set_requester(&run.admin, seat, employee.id, true)
        .await
        .unwrap();
    let token = run
        .store
        .employee_session(&run.admin, employee.id)
        .await
        .unwrap();
    let requester = run.store.authenticate(&token).await.unwrap();
    let submit = || {
        run.store.submit(
            &requester,
            seat,
            "Confidential issue",
            json!({"request":"Private material about an employee"}),
            "private-request",
        )
    };
    let (left, right) = tokio::join!(submit(), submit());
    let task = left.unwrap();
    assert_eq!(task, right.unwrap());
    assert_eq!(task.state, "waiting_approval");
    assert_eq!(drafts(&run, task.id).await, 1);
    assert!(
        run.store
            .detail(&requester, task.id)
            .await
            .unwrap()
            .review
            .is_none()
    );
    assert!(
        run.store
            .issue_publication(&requester, task.id)
            .await
            .is_err()
    );
    let detail = run.store.detail(&run.admin, task.id).await.unwrap();
    let review = detail.review.unwrap();
    let effect = serde_json::to_string(&review.effect).unwrap();
    assert!(!effect.contains("Confidential") && !effect.contains("Private material"));
    assert!(
        run.store
            .approve(&requester, review.id, &review.digest)
            .await
            .is_err()
    );
    let pending = run
        .store
        .issue_publication(&run.admin, task.id)
        .await
        .unwrap()
        .pending
        .unwrap();
    run.store
        .decline_issue(&run.admin, task.id, pending)
        .await
        .unwrap();
    let queued = submit().await.unwrap();
    assert_eq!(queued.state, "queued");
    assert!(
        run.store
            .approve(&run.admin, review.id, &review.digest)
            .await
            .is_err()
    );
    let revised = run
        .store
        .revise(
            &requester,
            task.id,
            queued.revision,
            "New private title",
            json!({"request":"Revised instructions"}),
        )
        .await
        .unwrap();
    assert_eq!(submit().await.unwrap(), revised);
    assert_eq!(drafts(&run, task.id).await, 1);
    run.store
        .close_manually(
            &run.admin,
            task.id,
            revised.revision,
            "Original work handled",
        )
        .await
        .unwrap();
    let original = run.store.detail(&requester, task.id).await.unwrap().task;
    let child = run
        .store
        .follow_up(
            &requester,
            task.id,
            FollowUp {
                revision: original.revision,
                seat_id: seat,
                title: "Check privately".into(),
                instructions: "Keep this follow-up private".into(),
                conflicting_evidence: false,
            },
            "follow-up",
        )
        .await
        .unwrap();
    assert_eq!(child.state, "queued");
    assert_eq!(drafts(&run, child.id).await, 0);
    // A request revised while a public draft is pending fences the draft.
    let revised = run
        .store
        .revise(
            &run.admin,
            run.task,
            1,
            "Updated",
            json!({"request":"Corrected"}),
        )
        .await
        .unwrap();
    assert_eq!(revised.state, "queued");
    assert!(
        run.store
            .issue_publication(&run.admin, run.task)
            .await
            .unwrap()
            .pending
            .is_none()
    );
    assert_eq!(drafts(&run, run.task).await, 1);
    assert!(site.lock().unwrap().sent.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn missing_or_ambiguous_authority_leaves_work_locally_queued_with_reason(pool: sqlx::PgPool) {
    let (run, site) = automatic(pool).await;
    let seat = seat(&run).await;
    let pending = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .review
        .unwrap();
    let (team, mut grant): (Uuid, sqlx::types::Json<Grant>) = sqlx::query_as(
        "SELECT team_id,grant_spec FROM eligible_bindings WHERE connection_id=$1 AND capability=$2",
    )
    .bind(run.connection)
    .bind(CAPABILITY)
    .fetch_one(run.store.postgres())
    .await
    .unwrap();
    grant
        .0
        .arguments
        .insert("author_id".into(), vec![json!("93")]);
    let binding = run
        .store
        .allow_binding(&run.admin, team, grant.0)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO grants(id,seat_id,binding_id,grant_spec)
         SELECT gen_random_uuid(),$1,id,grant_spec FROM eligible_bindings WHERE id=$2",
    )
    .bind(seat)
    .bind(binding)
    .execute(run.store.postgres())
    .await
    .unwrap();
    assert!(
        run.store
            .approve(&run.admin, pending.id, &pending.digest)
            .await
            .is_err()
    );
    for reason in ["ambiguous_destination", "no_destination", "ineligible"] {
        if reason == "no_destination" {
            run.store
                .revoke(&run.admin, Revocable::Connection, run.connection)
                .await
                .unwrap();
        }
        let input = if reason == "ineligible" {
            json!({"knowledge_citations":[]})
        } else {
            json!({})
        };
        let task = run
            .store
            .submit(&run.admin, seat, "Remain private", input, reason)
            .await
            .unwrap();
        assert_eq!(task.state, "queued");
        let state = run
            .store
            .issue_publication(&run.admin, task.id)
            .await
            .unwrap();
        assert_eq!(state.role_draft_skipped.as_deref(), Some(reason));
        assert!(state.pending.is_none() && !state.role_draft);
        assert_eq!(drafts(&run, task.id).await, 0);
    }
    assert!(site.lock().unwrap().sent.is_empty());
}
