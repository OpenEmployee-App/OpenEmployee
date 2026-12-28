use super::*;
use crate::Step;
use chrono::Duration;
use sqlx::PgPool;

async fn pending(store: &Store, actor: &Human, seat: Uuid, name: &str) -> Uuid {
    let role: String = sqlx::query_scalar("SELECT role FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(store.postgres())
        .await
        .unwrap();
    let task = store
        .submit(
            actor,
            seat,
            name,
            json!({
                "resource":format!("demo/{role}/{name}"),"field":"status","value":"confidential",
                "expected_revision":0
            }),
            name,
        )
        .await
        .unwrap();
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    task.id
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn decisions_are_not_a_requester_or_member_task_list(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seed = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seed.admin_token).await.unwrap();
    let person = store.add_employee(&admin, "Mixed access").await.unwrap().id;
    let who = store
        .authenticate(&store.employee_session(&admin, person).await.unwrap())
        .await
        .unwrap();
    let [a, b, c] = seed.seats[..] else {
        unreachable!()
    };
    for (seat, role) in [(a, "reviewer"), (b, "member")] {
        let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
        store
            .add_membership(&admin, person, team, role)
            .await
            .unwrap();
    }
    store.set_requester(&admin, c, person, true).await.unwrap();
    let member = pending(&store, &admin, b, "Member").await;
    let requested = pending(&store, &who, c, "Requester").await;
    for id in [member, requested] {
        assert!(!store.detail(&who, id).await.unwrap().can_review);
    }
    let undated = pending(&store, &admin, a, "Undated").await;
    let mut dated = [
        pending(&store, &admin, a, "First").await,
        pending(&store, &admin, a, "Second").await,
    ];
    dated.sort();
    let due = Utc::now() + Duration::hours(1);
    for task in dated {
        store
            .create_commitment(&admin, task, "Time-sensitive", due)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE tasks SET updated_at=statement_timestamp() WHERE id=ANY($1)")
        .bind(dated.as_slice())
        .execute(&pool)
        .await
        .unwrap();
    let one = |after| Query {
        after,
        limit: Some(1),
        ..Default::default()
    };
    let first = store.decisions(&who, one(None)).await.unwrap();
    assert_eq!(first.items.len(), 1);
    assert_eq!(first.items[0].task_id, dated[0]);
    assert_eq!(first.items[0].kind, Kind::Approve);
    assert_eq!(
        first.items[0].due_at.unwrap().timestamp_micros(),
        due.timestamp_micros()
    );
    assert!(!json!(first).to_string().contains("confidential"));
    let after = first.next_after.unwrap();
    assert_eq!(after.len(), 64);
    let approval = store.detail(&who, dated[0]).await.unwrap().review.unwrap();
    store
        .approve(&who, approval.id, &approval.digest)
        .await
        .unwrap();
    // The boundary still works after the prior decision leaves the inbox.
    let next = store.decisions(&who, one(Some(after))).await.unwrap();
    assert_eq!(next.items[0].task_id, dated[1]);
    let end = store
        .decisions(&who, one(next.next_after.clone()))
        .await
        .unwrap();
    assert_eq!(end.items[0].task_id, undated);
    assert!(end.items[0].due_at.is_none() && end.next_after.is_none());
    let audit = store
        .decisions(
            &admin,
            Query {
                seat: Some(a),
                ..one(None)
            },
        )
        .await
        .unwrap();
    assert_eq!(audit.items[0].task_id, dated[1]);
    let record: Value = sqlx::query_scalar("SELECT detail FROM history WHERE actor_id=$1 AND event='admin.decisions_inspected' ORDER BY seq DESC LIMIT 1")
        .bind(admin.id()).fetch_one(&pool).await.unwrap();
    assert_eq!(record, json!({"task_ids":[dated[1]]}));
    sqlx::query("DELETE FROM memberships WHERE principal_id=$1")
        .bind(person)
        .execute(&pool)
        .await
        .unwrap();
    let hidden = store.decisions(&who, one(next.next_after)).await.unwrap();
    assert!(hidden.items.is_empty() && hidden.next_after.is_none());
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE principal_id=$1")
        .bind(person)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        store.decisions(&who, Query::default()).await,
        Err(Error::Denied)
    ));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn confirmation_rechecks_the_proof_even_after_opening_the_inbox(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seed = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seed.admin_token).await.unwrap();
    let task = pending(&store, &admin, seed.seats[0], "Evidence").await;
    let proposal = store.detail(&admin, task).await.unwrap().review.unwrap();
    store
        .approve(&admin, proposal.id, &proposal.digest)
        .await
        .unwrap();
    let Step::Verified { attempt_id, .. } = store.fixture_step().await.unwrap() else {
        panic!("expected verified fixture receipt");
    };
    // Put the real receipt through the human review path used by live jobs.
    let revision: i64 = sqlx::query_scalar(
        "WITH t AS (UPDATE tasks SET state='waiting' WHERE id=$1 RETURNING *)
         INSERT INTO task_outcomes(task_id,revision,report,evidence,proposed_by)
         SELECT t.id,t.revision,'Ready for review',ARRAY[$2::uuid],s.principal_id
         FROM t JOIN seats s ON s.id=t.seat_id RETURNING revision",
    )
    .bind(task)
    .bind(attempt_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        store
            .decisions(&admin, Query::default())
            .await
            .unwrap()
            .items[0]
            .kind,
        Kind::Verify
    );
    let open = store.detail(&admin, task).await.unwrap().outcome.unwrap();
    assert_eq!(open.evidence, vec![attempt_id]);
    assert_eq!(
        open.check,
        Some(crate::OutcomeCheck::Ready {
            receipts: 1,
            runs: 0,
            handoffs: 0
        })
    );
    sqlx::query("UPDATE receipts SET verified=false WHERE attempt_id=$1")
        .bind(attempt_id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        store
            .decisions(&admin, Query::default())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert!(
        store
            .verify_outcome(&admin, task, revision, Some("Do not send"))
            .await
            .is_err()
    );
    let held = store.detail(&admin, task).await.unwrap();
    assert_eq!(held.task.state, "waiting");
    assert!(held.shared_result.is_none());
    assert_eq!(
        held.outcome.unwrap().check,
        Some(crate::OutcomeCheck::ProofUnavailable)
    );
    sqlx::query("UPDATE receipts SET verified=true WHERE attempt_id=$1")
        .bind(attempt_id)
        .execute(&pool)
        .await
        .unwrap();
    for invalid in [vec![], vec![Uuid::new_v4()], vec![attempt_id, attempt_id]] {
        sqlx::query("UPDATE task_outcomes SET evidence=$2 WHERE task_id=$1")
            .bind(task)
            .bind(invalid)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            store
                .verify_outcome(&admin, task, revision, None)
                .await
                .is_err()
        );
    }
    sqlx::query("UPDATE task_outcomes SET evidence=ARRAY[$2::uuid] WHERE task_id=$1")
        .bind(task)
        .bind(attempt_id)
        .execute(&pool)
        .await
        .unwrap();
    store
        .verify_outcome(&admin, task, revision, Some("Checked"))
        .await
        .unwrap();
    assert_eq!(store.detail(&admin, task).await.unwrap().task.state, "done");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn decisions_exclude_stale_approved_unsupported_and_revoked_records(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seed = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seed.admin_token).await.unwrap();
    let [a, b, c] = seed.seats[..] else {
        unreachable!()
    };
    let stale = pending(&store, &admin, a, "OldRevision").await;
    let changed = pending(&store, &admin, a, "DifferentEffect").await;
    let allowed = pending(&store, &admin, a, "Eligible").await;
    let done = pending(&store, &admin, a, "Approved").await;
    let policy = pending(&store, &admin, b, "Policy").await;
    pending(&store, &admin, c, "Revoked").await;
    sqlx::query("UPDATE tasks SET revision=revision+1 WHERE id=$1")
        .bind(stale)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE proposals SET effect=jsonb_set(effect,'{arguments,value}',to_jsonb('new'::text)) WHERE task_id=$1")
        .bind(changed).execute(&pool).await.unwrap();
    sqlx::query("UPDATE proposals SET policy_revision=policy_revision+1 WHERE task_id=$1")
        .bind(policy)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE grants SET revoked_at=clock_timestamp() WHERE seat_id=$1")
        .bind(c)
        .execute(&pool)
        .await
        .unwrap();
    let approved = store.detail(&admin, done).await.unwrap().review.unwrap();
    store
        .approve(&admin, approved.id, &approved.digest)
        .await
        .unwrap();
    sqlx::query("UPDATE tasks SET state='waiting_approval' WHERE id=$1")
        .bind(done)
        .execute(&pool)
        .await
        .unwrap();
    // Generic operator holds and missing proof are not actionable outcomes.
    sqlx::query("WITH t AS (
        INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
        VALUES(gen_random_uuid(),$1,$2,'Unsupported proof','{}','waiting') RETURNING id
      ) INSERT INTO task_outcomes(task_id,revision,report,evidence,proposed_by)
        SELECT t.id,1,'Unconfirmed',ARRAY[gen_random_uuid()],s.principal_id FROM t,seats s WHERE s.id=$1")
        .bind(a).bind(admin.id).execute(&pool).await.unwrap();
    let page = store
        .decisions(
            &admin,
            Query {
                limit: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].task_id, allowed);
    assert!(page.next_after.is_none());
    for kind in [Kind::Reconcile, Kind::Verify] {
        let page = store
            .decisions(
                &admin,
                Query {
                    kind: Some(kind),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(page.items.is_empty() && page.next_after.is_none());
    }
}
