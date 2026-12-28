use crate::{Correction, Draft, Error, FeedbackScope, FollowUp, PublishAudience, Store};
use serde_json::json;
use sqlx::PgPool;

async fn observe_wait(gate: &mut sqlx::PgConnection) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
             AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
        )
        .fetch_one(&mut *gate)
        .await
        .unwrap()
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_sign_in_expiring_during_a_seat_wait_cannot_change_a_request(pool: PgPool) {
    let store = Store { pool };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let original = store
        .submit(
            &admin,
            seat,
            "Original",
            json!({"request":"Check dates"}),
            "initial",
        )
        .await
        .unwrap();
    let mut gate = store.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM seats WHERE id=$1 FOR UPDATE")
        .bind(seat)
        .execute(&mut *gate)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE sessions SET expires_at=clock_timestamp()+interval '2 seconds' WHERE session_id=$1",
    )
    .bind(admin.session)
    .execute(&store.pool)
    .await
    .unwrap();
    let release = async {
        // Observe the actual seat wait before expiring the sign-in. The
        // original checks hold a shared lock, so revocation would serialize.
        observe_wait(&mut gate).await;
        sqlx::query("SELECT pg_sleep_until(expires_at) FROM sessions WHERE session_id=$1")
            .bind(admin.session)
            .execute(&mut *gate)
            .await
            .unwrap();
        gate.commit().await.unwrap();
    };
    let note = Correction {
        revision: 1,
        scope: FeedbackScope::Task,
        note: "Check again".into(),
    };
    let (edit, stop, close, correct, ()) = tokio::join!(
        store.revise(&admin, original.id, 1, "New title", json!({})),
        store.cancel(&admin, original.id, 1),
        store.close_manually(&admin, original.id, 1, "End task"),
        store.correct(&admin, original.id, note),
        release
    );
    assert!(matches!(edit, Err(Error::Denied)));
    assert!(matches!(stop, Err(Error::Denied)));
    assert!(matches!(close, Err(Error::Denied)));
    assert!(matches!(correct, Err(Error::Denied)));
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT revision=1 AND title='Original' AND state='queued'
           AND NOT EXISTS(SELECT FROM task_feedback WHERE task_id=$1)
           AND NOT EXISTS(SELECT FROM history WHERE task_id=$1 AND event<>'task.assigned')
         FROM tasks WHERE id=$1"
        )
        .bind(original.id)
        .fetch_one(&store.pool)
        .await
        .unwrap()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_reviewer_withdrawn_while_checking_help_cannot_redirect_or_close_work(pool: PgPool) {
    let store = Store { pool };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&store.pool)
        .await
        .unwrap();
    let reviewer = crate::Human::internal(store.add_employee(&admin, "Reviewer").await.unwrap().id);
    let task = store
        .submit(&admin, seat, "Original", json!({}), "initial")
        .await
        .unwrap();
    let helper = store
        .handoff(
            &admin,
            task.id,
            crate::Handoff {
                revision: 1,
                destination: fixture.seats[2],
                title: "Review the dates".into(),
                shared_context: json!({"request":"Which month?"}),
                commitment_id: None,
            },
            "check-dates",
        )
        .await
        .unwrap();
    for close in [false, true] {
        store
            .add_membership(&admin, reviewer.id(), team, "reviewer")
            .await
            .unwrap();
        let mut gate = store.pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM tasks WHERE id=$1 FOR UPDATE")
            .bind(helper.id)
            .execute(&mut *gate)
            .await
            .unwrap();
        let withdraw = async {
            observe_wait(&mut gate).await;
            store
                .add_membership(&admin, reviewer.id(), team, "member")
                .await
                .unwrap();
            gate.commit().await.unwrap();
        };
        let change = async {
            if close {
                store
                    .close_manually(&reviewer, task.id, 1, "End task")
                    .await
            } else {
                let note = Correction {
                    revision: 1,
                    scope: FeedbackScope::Task,
                    note: "Recheck dates".into(),
                };
                store.correct(&reviewer, task.id, note).await.map(|_| ())
            }
        };
        let (result, ()) = tokio::join!(change, withdraw);
        assert!(matches!(result, Err(Error::Denied)));
        assert_eq!(store.detail(&admin, task.id).await.unwrap().task, task);
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM task_feedback")
            .fetch_one(&store.pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn repeated_disputes_keep_older_links_scoped_even_when_another_request_arrives(pool: PgPool) {
    let store = Store { pool };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let other = crate::Human::internal(store.add_employee(&admin, "Unrelated").await.unwrap().id);
    let seat = fixture.seats[0];
    let original = store
        .submit(&admin, seat, "Original", json!({}), "first")
        .await
        .unwrap();
    store
        .close_manually(&admin, original.id, 1, "Not verified")
        .await
        .unwrap();
    let dispute = |title: &str| FollowUp {
        seat_id: seat,
        revision: 2,
        title: title.into(),
        instructions: "Private report".into(),
        conflicting_evidence: true,
    };
    let mut ids = vec![];
    for number in 0..14 {
        let key = format!("dispute-{number}");
        let child = store
            .follow_up(&admin, original.id, dispute(&key), &key)
            .await
            .unwrap();
        ids.push(child.id);
    }
    let actions = store
        .detail(&admin, original.id)
        .await
        .unwrap()
        .request_actions
        .unwrap();
    let cursor = actions.next_before.unwrap();
    assert_eq!(actions.links.len(), 6);
    let another = store
        .follow_up(&admin, original.id, dispute("Newer"), "newer")
        .await
        .unwrap();
    let (middle, next) = store
        .earlier_follow_ups(&admin, original.id, cursor)
        .await
        .unwrap();
    assert_eq!(middle.len(), 6);
    let (last, done) = store
        .earlier_follow_ups(&admin, original.id, next.unwrap())
        .await
        .unwrap();
    assert!(done.is_none() && last.len() == 2);
    let all = actions
        .links
        .into_iter()
        .chain(middle)
        .chain(last)
        .map(|link| {
            assert!(link.conflicting_evidence && !link.original);
            link.task_id
        })
        .collect::<Vec<_>>();
    ids.reverse();
    assert_eq!(all, ids);
    assert!(!all.contains(&another.id));
    assert!(matches!(
        store.earlier_follow_ups(&other, original.id, cursor).await,
        Err(Error::NotFound)
    ));
    // A cursor from a different source cannot reveal another set of links.
    let (unrelated, next) = store
        .earlier_follow_ups(&admin, original.id, fixture.seats[1])
        .await
        .unwrap();
    assert!(unrelated.is_empty() && next.is_none());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn lost_correction_response_is_recoverable_after_the_original_closes(pool: PgPool) {
    let store = Store { pool };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let reader = store.add_employee(&admin, "Requester").await.unwrap().id;
    let person = store
        .authenticate(&store.employee_session(&admin, reader).await.unwrap())
        .await
        .unwrap();
    store
        .set_requester(&admin, seat, reader, true)
        .await
        .unwrap();
    let structured = |code: &str| json!({"research_brief":{"question":format!("Verify {code}"),"fields":["date"]}});
    let first = store
        .submit(
            &person,
            seat,
            "Delivery",
            structured("INV-100"),
            "submitted",
        )
        .await
        .unwrap();
    let original = store
        .revise(
            &person,
            first.id,
            first.revision,
            "Revised delivery",
            structured("INV-101"),
        )
        .await
        .unwrap();
    let detail = store.detail(&person, original.id).await.unwrap();
    assert_eq!(detail.instructions.as_deref(), Some("Verify INV-101"));
    let actions = detail.request_actions.unwrap();
    assert!(!actions.edit && actions.cancel && !actions.follow_up);
    let promise = store
        .create_commitment(
            &admin,
            original.id,
            "Contact shipping",
            chrono::Utc::now() + chrono::Duration::days(1),
        )
        .await
        .unwrap();
    let dispute = || FollowUp {
        revision: original.revision,
        seat_id: seat,
        title: "Check the date".into(),
        instructions: "The receipt disagrees with the shipping date.".into(),
        conflicting_evidence: true,
    };
    let correction = store
        .follow_up(&person, original.id, dispute(), "lost")
        .await
        .unwrap();
    store
        .close_manually(
            &admin,
            original.id,
            original.revision,
            "Investigating separately",
        )
        .await
        .unwrap();

    // A lost 202 followed by closure is not a reason to assign a second task.
    let replay = store
        .follow_up(&person, original.id, dispute(), "lost")
        .await
        .unwrap();
    assert_eq!(replay.id, correction.id);
    for (body, key) in [
        (dispute(), "different"),
        (
            FollowUp {
                conflicting_evidence: false,
                ..dispute()
            },
            "lost",
        ),
    ] {
        assert!(matches!(
            store.follow_up(&person, original.id, body, key).await,
            Err(Error::Conflict(_))
        ));
    }
    let detail = store.detail(&person, original.id).await.unwrap();
    assert_eq!(detail.task.state, "closed");
    assert_eq!(detail.request_actions.unwrap().links.len(), 1);
    let remaining = store.commitments(&admin).await.unwrap();
    assert_eq!(
        (remaining[0].id, remaining[0].state.as_str()),
        (promise.id, "planned")
    );
    store
        .set_requester(&admin, seat, reader, false)
        .await
        .unwrap();
    assert!(matches!(
        store
            .follow_up(&person, original.id, dispute(), "lost")
            .await,
        Err(Error::Denied)
    ));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn publication_locks_in_the_request_even_when_the_file_later_expires(pool: PgPool) {
    let store = Store { pool };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let input = json!({"request":"Prepare the monthly report"});
    let task = store
        .submit(
            &admin,
            fixture.seats[0],
            "Report",
            input.clone(),
            "file-report",
        )
        .await
        .unwrap();
    let file = store
        .save_artifact(
            &admin,
            Draft {
                task: task.id,
                label: "Report".to_owned(),
                prior: None,
                days: 1,
            },
            &"d".repeat(64),
            16,
        )
        .await
        .unwrap();
    let pending = store
        .revise(
            &admin,
            task.id,
            task.revision,
            "Monthly report",
            input.clone(),
        )
        .await
        .unwrap();
    store
        .publish_artifact(&admin, file.id, PublishAudience::Requester)
        .await
        .unwrap();
    assert!(matches!(
        store.cancel(&admin, task.id, pending.revision).await,
        Err(Error::Conflict(_))
    ));
    sqlx::query("UPDATE artifact_revisions SET expires_at=now()-interval '1 minute' WHERE id=$1")
        .bind(file.id)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(matches!(
        store
            .revise(&admin, task.id, pending.revision, "Different report", input)
            .await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(store.detail(&admin, task.id).await.unwrap().task, pending);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn follow_up_is_a_fresh_assignment_and_does_not_reopen_or_copy_a_promise(pool: PgPool) {
    let store = Store { pool };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let employee = store.add_employee(&admin, "Requester").await.unwrap().id;
    let person = store
        .authenticate(&store.employee_session(&admin, employee).await.unwrap())
        .await
        .unwrap();
    store
        .set_requester(&admin, seat, employee, true)
        .await
        .unwrap();
    let original = store
        .submit(
            &person,
            seat,
            "File the report",
            json!({"request":"Read the first filing","internal":"not follow-up context"}),
            "req-first",
        )
        .await
        .unwrap();
    let draft = |revision| FollowUp {
        revision,
        seat_id: seat,
        title: "Check the correction".into(),
        instructions: "Confirm the replacement date".into(),
        conflicting_evidence: true,
    };
    let actions = store
        .detail(&person, original.id)
        .await
        .unwrap()
        .request_actions
        .unwrap();
    assert!(actions.cancel && !actions.edit && !actions.close && !actions.follow_up);
    assert!(matches!(
        store
            .follow_up(&person, original.id, draft(1), "correction")
            .await,
        Err(Error::Conflict(_))
    ));
    let promise = store
        .create_commitment(
            &admin,
            original.id,
            "Obtain the filing receipt",
            chrono::Utc::now() + chrono::Duration::hours(1),
        )
        .await
        .unwrap();
    let actions = store
        .detail(&person, original.id)
        .await
        .unwrap()
        .request_actions
        .unwrap();
    assert!(!actions.cancel && !actions.edit && !actions.close && actions.follow_up);
    let revise_by_note = |scope| Correction {
        revision: 1,
        scope,
        note: "Replace the filing".into(),
    };
    for scope in [FeedbackScope::Task, FeedbackScope::Personal] {
        assert!(matches!(
            store
                .correct(&person, original.id, revise_by_note(scope))
                .await,
            Err(Error::Conflict(_))
        ));
    }
    store
        .close_manually(&admin, original.id, 1, "Await separate receipt")
        .await
        .unwrap();
    assert!(matches!(
        store
            .follow_up(&person, original.id, draft(1), "correction")
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store
            .follow_up(&admin, original.id, draft(2), "correction")
            .await,
        Err(Error::NotFound)
    ));
    let (first, second) = tokio::join!(
        store.follow_up(&person, original.id, draft(2), "correction"),
        store.follow_up(&person, original.id, draft(2), "correction")
    );
    let new_task = first.unwrap();
    assert_eq!(second.unwrap(), new_task);
    assert_ne!(new_task.id, original.id);
    let current = store.detail(&person, original.id).await.unwrap();
    assert_eq!(
        (current.task.state.as_str(), current.task.revision),
        ("closed", 2)
    );
    assert!(current.outcome.is_none() && current.receipts.is_empty());
    let links = current.request_actions.unwrap().links;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].task_id, new_task.id);
    assert!(links[0].conflicting_evidence && !links[0].original);
    let next = store
        .detail(&person, new_task.id)
        .await
        .unwrap()
        .request_actions
        .unwrap();
    assert!(next.cancel && next.edit && next.links[0].original);
    assert_eq!(next.links[0].task_id, original.id);
    let (input, independent): (serde_json::Value, bool) = sqlx::query_as(
        "SELECT input, parent_id IS NULL AND pinned_model IS NULL AND NOT EXISTS(
           SELECT 1 FROM commitment_tasks WHERE task_id=$1)
         FROM tasks WHERE id=$1",
    )
    .bind(new_task.id)
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert_eq!(input, json!({"request":"Confirm the replacement date"}));
    assert!(independent);
    let outstanding = store.commitments(&admin).await.unwrap();
    assert_eq!(outstanding[0].id, promise.id);
    assert_eq!(outstanding[0].state, "planned");
    assert!(matches!(
        store
            .submit(&person, seat, &new_task.title, input, "correction")
            .await,
        Err(Error::Conflict(_))
    ));
    let changed = FollowUp {
        conflicting_evidence: false,
        ..draft(2)
    };
    assert!(matches!(
        store
            .follow_up(&person, original.id, changed, "correction")
            .await,
        Err(Error::Conflict(_))
    ));
    store
        .set_requester(&admin, seat, employee, false)
        .await
        .unwrap();
    assert!(matches!(
        store
            .revise(
                &person,
                new_task.id,
                new_task.revision,
                "Give the employee more work",
                json!({"request":"Check again"})
            )
            .await,
        Err(Error::Denied)
    ));
    let revoked = store
        .detail(&person, new_task.id)
        .await
        .unwrap()
        .request_actions
        .unwrap();
    assert!(revoked.cancel && !revoked.edit && !revoked.follow_up);
    for scope in [FeedbackScope::Task, FeedbackScope::Personal] {
        assert!(matches!(
            store
                .correct(&person, new_task.id, revise_by_note(scope))
                .await,
            Err(Error::Denied)
        ));
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM task_feedback")
            .fetch_one(&store.pool)
            .await
            .unwrap(),
        0
    );
    store
        .cancel(&person, new_task.id, new_task.revision)
        .await
        .unwrap();
    assert_eq!(
        store
            .detail(&person, original.id)
            .await
            .unwrap()
            .request_actions
            .unwrap()
            .links[0]
            .state,
        "canceled"
    );
    assert!(matches!(
        store
            .follow_up(&person, original.id, draft(2), "another")
            .await,
        Err(Error::Denied)
    ));
    assert!(
        !store
            .detail(&person, original.id)
            .await
            .unwrap()
            .request_actions
            .unwrap()
            .follow_up
    );
}
