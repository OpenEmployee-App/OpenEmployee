//! Source grants stay intact. Only the decision's time window closes.
use super::*;

enum Wait {
    Journal,
    Card,
}

async fn cross_deadline<T>(
    pool: &sqlx::PgPool,
    deadline: DateTime<Utc>,
    wait: Wait,
    request: impl Future<Output = T>,
) -> T {
    let (statement, table) = match wait {
        Wait::Journal => ("LOCK TABLE history IN SHARE MODE", "history"),
        Wait::Card => ("LOCK TABLE chat_cards IN SHARE MODE", "chat_cards"),
    };
    let mut gate = pool.begin().await.unwrap();
    sqlx::query(statement).execute(&mut *gate).await.unwrap();
    let release = async {
        wait_for_write(&mut gate, table).await;
        sqlx::query("SELECT pg_sleep_until($1::timestamptz + interval '1 millisecond')")
            .bind(deadline)
            .execute(&mut *gate)
            .await
            .unwrap();
        gate.commit().await.unwrap();
    };
    tokio::join!(request, release).0
}

async fn card_deadline(pool: &sqlx::PgPool, card: Uuid) -> DateTime<Utc> {
    sqlx::query_scalar(
        "UPDATE chat_cards SET expires_at=clock_timestamp()+interval '3 seconds'
        WHERE id=$1 RETURNING expires_at",
    )
    .bind(card)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn still_pending(case: &Case, task: Uuid, proposal: Uuid, reviewer: Uuid) {
    let pool = case.ledger.store.postgres();
    let observed: (String, bool, bool, i64, i64, i64) = sqlx::query_as(
        "SELECT state,task_knowledge_current(id),task_knowledge_readable(id,$3),
         (SELECT count(*) FROM approvals WHERE proposal_id=$2),
         (SELECT count(*) FROM history WHERE task_id=$1 AND event IN ('effect.approved','card.responded')),
         (SELECT count(*) FROM attempts WHERE proposal_id=$2)
         FROM tasks WHERE id=$1"
    ).bind(task).bind(proposal).bind(reviewer).fetch_one(pool).await.unwrap();
    assert_eq!(observed, ("waiting_approval".into(), true, true, 0, 0, 0));
    case.assert_io(0);
}

async fn verify_once(case: &Case, task: Uuid) {
    let Ledger { store, admin, .. } = &case.ledger;
    let result = Box::pin(case.runtime.step(store, None)).await.unwrap();
    let Step::Verified {
        task_id,
        attempt_id,
    } = result
    else {
        panic!("missing invoice receipt: {result:?}")
    };
    assert_eq!(task_id, task);
    case.assert_io(1);
    assert_eq!(
        Box::pin(case.runtime.step(store, None)).await.unwrap(),
        Step::OutcomeReview { task_id: task }
    );
    let current = store.detail(admin, task).await.unwrap();
    assert_eq!(current.outcome.unwrap().evidence, vec![attempt_id]);
    store
        .verify_outcome(admin, task, current.task.revision, None)
        .await
        .unwrap();
    assert_eq!(store.detail(admin, task).await.unwrap().task.state, "done");
    assert_eq!(
        Box::pin(case.runtime.step(store, None)).await.unwrap(),
        Step::Idle
    );
    assert_eq!(case.observed.calls.lock().unwrap().len(), 2);
    case.assert_ledger_io(1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn desk_proof_expires_while_approval_history_waits(pool: sqlx::PgPool) {
    let case = Case::start(pool.clone()).await;
    let Ledger { store, admin, .. } = &case.ledger;

    // Exercise the same short review limit used by an installed proof
    // evaluator. Only this disposable SQLx database implements the fixture.
    sqlx::raw_sql(
        "CREATE TABLE fixture_review_limit (valid_until timestamptz);
        CREATE FUNCTION oe_review_evidence_until(uuid,uuid,timestamptz) RETURNS timestamptz
        LANGUAGE sql AS $$ SELECT valid_until FROM fixture_review_limit
                            WHERE valid_until>clock_timestamp() $$;",
    )
    .execute(&pool)
    .await
    .unwrap();
    let capability = "billing.reconcile";
    let rules = json!({"require_review":[capability],"review_proof":{
        "capabilities":[capability],"public_key":"A".repeat(43),
        "provider":"company","tenant":"west"
    }});
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(rules)
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    let (task, review) = case.proposal().await;
    assert!(review.requires_session_proof);
    let until = sqlx::query_scalar(
        "INSERT INTO fixture_review_limit VALUES (clock_timestamp()+interval '3 seconds') RETURNING valid_until"
    ).fetch_one(&pool).await.unwrap();
    let decision = cross_deadline(
        &pool,
        until,
        Wait::Journal,
        store.approve(admin, review.id, &review.digest),
    )
    .await;
    still_pending(&case, task, review.id, admin.id()).await;
    assert!(matches!(decision, Err(Error::Conflict(_))));
    sqlx::query(
        "UPDATE fixture_review_limit SET valid_until=clock_timestamp()+interval '5 minutes'",
    )
    .execute(&pool)
    .await
    .unwrap();
    store
        .approve(admin, review.id, &review.digest)
        .await
        .unwrap();
    verify_once(&case, task).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn desk_session_expires_while_approval_history_waits(pool: sqlx::PgPool) {
    let case = Case::start(pool.clone()).await;
    let (task, review) = case.proposal().await;
    let Ledger { store, admin, .. } = &case.ledger;
    let token = store.employee_session(admin, case.reviewer).await.unwrap();
    let reviewer = store.authenticate(&token).await.unwrap();
    let until = sqlx::query_scalar(
        "UPDATE sessions SET expires_at=clock_timestamp()+interval '3 seconds'
        WHERE principal_id=$1 RETURNING expires_at",
    )
    .bind(case.reviewer)
    .fetch_one(&pool)
    .await
    .unwrap();
    let decision = cross_deadline(
        &pool,
        until,
        Wait::Journal,
        store.approve(&reviewer, review.id, &review.digest),
    )
    .await;
    still_pending(&case, task, review.id, reviewer.id()).await;
    assert!(matches!(decision, Err(Error::Denied)));
    store
        .approve(admin, review.id, &review.digest)
        .await
        .unwrap();
    verify_once(&case, task).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn approval_card_expires_while_its_final_update_waits(pool: sqlx::PgPool) {
    let case = Case::start(pool.clone()).await;
    let (task, review) = case.proposal().await;
    let store = &case.ledger.store;
    let actor = reviewer_chat(&case).await;
    let (card, action_ref) = offer(&case, &actor, task, Some(review.id)).await;
    let approve = |id| store.act_on_card(response(&actor, id, CardAction::Approve));
    let until = card_deadline(&pool, card).await;
    let result = cross_deadline(&pool, until, Wait::Card, approve(action_ref)).await;
    still_pending(&case, task, review.id, case.reviewer).await;
    assert!(matches!(result, Err(Error::Conflict(_))));
    assert!(matches!(approve(action_ref).await, Err(Error::Conflict(_))));
    assert!(store.card_inbox(&actor).await.unwrap().is_none());
    assert_expired(&pool, card, "offered", 0).await;

    let (_, fresh) = offer(&case, &actor, task, Some(review.id)).await;
    assert!(approve(fresh).await.unwrap());
    assert!(!approve(fresh).await.unwrap());
    verify_once(&case, task).await;
}

async fn assert_expired(pool: &sqlx::PgPool, card: Uuid, state: &str, callbacks: i64) {
    let outcome: (String, bool, i64, i64) = sqlx::query_as(
        "SELECT state, evidence IS NULL AND expires_at<=clock_timestamp(),
            (SELECT count(*) FROM chat_card_callbacks WHERE card_id=$1),
            (SELECT count(*) FROM history WHERE event='card.responded' AND detail->>'card'=$1::uuid::text)
          FROM chat_cards WHERE id=$1"
    ).bind(card).fetch_one(pool).await.unwrap();
    assert_eq!(outcome, (state.to_owned(), true, callbacks, callbacks));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expired_help_response_cannot_save_acceptance_or_completion(pool: sqlx::PgPool) {
    let case = Case::start(pool.clone()).await;
    let Ledger {
        store, admin, seat, ..
    } = &case.ledger;
    let actor = reviewer_chat(&case).await;
    let task = store
        .submit(admin, *seat, "Check receipt", json!({}), "help")
        .await
        .unwrap()
        .id;
    let lease = store.claim_live().await.unwrap().unwrap();
    store.hold(&lease, "model_requested_review").await.unwrap();
    for action in [CardAction::Accept, CardAction::Complete] {
        let (card, action_ref) = offer(&case, &actor, task, None).await;
        let send = |action| store.act_on_card(response(&actor, action_ref, action));
        let (prior, count) = if action == CardAction::Complete {
            assert!(send(CardAction::Accept).await.unwrap());
            ("accepted", 1)
        } else {
            ("offered", 0)
        };
        let until = card_deadline(&pool, card).await;
        let result = cross_deadline(&pool, until, Wait::Journal, send(action)).await;
        assert_expired(&pool, card, prior, count).await;
        assert!(matches!(result, Err(Error::Conflict(_))));
    }
}
