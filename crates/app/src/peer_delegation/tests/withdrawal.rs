use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn withdrawal_does_not_hide_an_uncertain_write_or_authorize_a_second_one(pool: sqlx::PgPool) {
    recovery(pool, false).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_revised_promise_keeps_readback_without_renewing_the_agreement(pool: sqlx::PgPool) {
    recovery(pool, true).await;
}

async fn interrupted(pool: sqlx::PgPool) -> (Case, Uuid, Uuid, Uuid) {
    let c = Case::new(pool, true).await;
    let id = c.accepted().await;
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    let child = c.child(id).await;
    assert_eq!(c.step().await, Step::AwaitingApproval { task_id: child });
    let review = c
        .store
        .detail(&c.recipient, child)
        .await
        .unwrap()
        .review
        .unwrap();
    c.store
        .approve(&c.recipient, review.id, &review.digest)
        .await
        .unwrap();
    c.site.lost_write.store(1, Ordering::SeqCst);
    let Step::Reconciliation {
        task_id,
        attempt_id,
    } = c.step().await
    else {
        panic!("missing interrupted dispatch");
    };
    assert_eq!(task_id, child);
    (c, id, child, attempt_id)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn receiving_reviewer_loses_readback_during_a_grant_wait(pool: sqlx::PgPool) {
    let (c, _, child, attempt) = interrupted(pool).await;
    let reads = c.site.reads.load(Ordering::SeqCst);
    let result = super::terms::while_waiting_for_grant(
        &c,
        c.runtime.reconcile(&c.store, &c.recipient, attempt, None),
        async {
            c.store
                .add_membership(&c.admin, c.recipient.id(), c.recipient_team, "member")
                .await
                .unwrap();
        },
    )
    .await;
    assert!(
        matches!(result, Err(Error::Denied | Error::NotFound)),
        "demoted reviewer: {result:?}"
    );
    assert_eq!(c.site.reads.load(Ordering::SeqCst), reads);
    let detail = c.store.detail(&c.recipient, child).await.unwrap();
    assert!(detail.result_check.is_none());
    assert_eq!(detail.task.state, "needs_reconciliation");
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn demotion_during_confirmation_cannot_record_a_late_receipt(pool: sqlx::PgPool) {
    let (c, _, child, attempt) = interrupted(pool).await;
    let permit = c
        .store
        .prepare_live_reconciliation(&c.recipient, attempt)
        .await
        .unwrap();
    let evidence = json!({"key":"ENG-7","fields":{"summary":"Review ready"},
        "applied_attempt":attempt,
        "record_version_sha256":openemployee_domain::sha256(b"\"issue-v42\"")});
    let result = super::terms::while_waiting_for_grant(
        &c,
        c.store
            .confirm_live_reconciliation(&c.recipient, permit, evidence),
        async {
            // A foreign-key check may proceed, but a competing task edit must wait.
            let conflict = sqlx::query("SELECT id FROM tasks WHERE id=$1 FOR NO KEY UPDATE NOWAIT")
                .bind(child)
                .execute(c.store.postgres())
                .await
                .unwrap_err();
            assert_eq!(
                conflict
                    .as_database_error()
                    .and_then(|e| e.code())
                    .as_deref(),
                Some("55P03")
            );
            c.store
                .add_membership(&c.admin, c.recipient.id(), c.recipient_team, "member")
                .await
                .unwrap();
        },
    )
    .await;
    assert!(matches!(result, Err(Error::Denied | Error::NotFound)));
    let detail = c.store.detail(&c.recipient, child).await.unwrap();
    assert!(detail.receipts.is_empty());
    assert!(detail.result_check.is_none());
    assert_eq!(detail.task.state, "needs_reconciliation");
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_replacement_grant_cannot_settle_the_original_attempt(pool: sqlx::PgPool) {
    let (c, id, child, attempt) = interrupted(pool).await;
    let permit = c
        .store
        .prepare_live_reconciliation(&c.recipient, attempt)
        .await
        .unwrap();
    let changed = sqlx::query(
        "WITH replaced AS (
             UPDATE grants SET revoked_at=clock_timestamp()
             WHERE id=(SELECT grant_id FROM peer_delegations WHERE id=$1)
             RETURNING seat_id,binding_id,grant_spec
         ) INSERT INTO grants(id,seat_id,binding_id,grant_spec)
           SELECT gen_random_uuid(),seat_id,binding_id,grant_spec FROM replaced",
    )
    .bind(id)
    .execute(c.store.postgres())
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    assert!(matches!(
        c.store
            .confirm_live_reconciliation(
                &c.recipient,
                permit,
                json!({"key":"ENG-7","fields":{"summary":"Review ready"}})
            )
            .await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        c.store
            .prepare_live_reconciliation(&c.recipient, attempt)
            .await,
        Err(Error::Denied)
    ));
    let detail = c.store.detail(&c.recipient, child).await.unwrap();
    assert!(detail.result_check.is_none());
    assert!(detail.receipts.is_empty());
    assert_eq!(detail.task.state, "needs_reconciliation");
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 1);
}

async fn recovery(pool: sqlx::PgPool, revised: bool) {
    let (c, id, child, attempt_id) = interrupted(pool).await;
    if revised {
        sqlx::query("UPDATE commitments SET due_at=due_at+interval '1 hour',revision=revision+1 WHERE id=$1")
            .bind(c.promise).execute(c.store.postgres()).await.unwrap();
    } else {
        c.store.revoke_peer_delegation(&c.sender, id).await.unwrap();
    }
    let restarted = Store::from_pool(c.store.postgres().clone()).await.unwrap();
    let inbox = restarted
        .decisions(&c.recipient, Default::default())
        .await
        .unwrap();
    assert_eq!(inbox.items.len(), 1);
    assert_eq!(
        inbox.items[0].kind,
        openemployee_store::decisions::Kind::Reconcile
    );
    assert_eq!(inbox.items[0].task_id, child);
    let temp = restarted.authenticate(&c.unverified).await.unwrap();
    // The inbox, task detail and result check have the same independent
    // sign-in requirement, including after a restart.
    let reads = c.site.reads.load(Ordering::SeqCst);
    let direct = c
        .runtime
        .reconcile(&restarted, &temp, attempt_id, None)
        .await;
    assert!(
        matches!(direct, Err(Error::Denied)),
        "temporary reviewer: {direct:?}"
    );
    assert_eq!(c.site.reads.load(Ordering::SeqCst), reads);
    assert!(
        restarted
            .detail(&temp, child)
            .await
            .unwrap()
            .result_check
            .is_none()
    );
    let permit = restarted
        .prepare_live_reconciliation(&c.recipient, attempt_id)
        .await
        .unwrap();
    assert!(matches!(
        restarted
            .confirm_live_reconciliation(
                &temp,
                permit,
                json!({"key":"ENG-7","fields":{"summary":"Review ready"}})
            )
            .await,
        Err(Error::Denied)
    ));
    for actor in [&temp, &c.sender] {
        assert!(
            restarted
                .decisions(actor, Default::default())
                .await
                .unwrap()
                .items
                .is_empty()
        );
    }
    assert!(restarted.retry_held(&c.sender, c.task, 1).await.is_err());
    assert!(
        restarted
            .offer_delegation(&c.sender, c.task, c.offer())
            .await
            .is_err()
    );
    assert!(
        restarted
            .close_manually(&c.recipient, child, 1, "Unknown result")
            .await
            .is_err()
    );
    assert_eq!(c.step().await, Step::Idle);
    assert!(
        !c.runtime
            .reconcile(&restarted, &c.recipient, attempt_id, None)
            .await
            .unwrap()
    );
    c.site.lost_write.store(0, Ordering::SeqCst);
    assert!(
        c.runtime
            .reconcile(&restarted, &c.recipient, attempt_id, None)
            .await
            .unwrap()
    );
    assert_eq!(c.step().await, Step::Held { task_id: child });
    let result = restarted.detail(&c.recipient, child).await.unwrap();
    assert_eq!(result.receipts.len(), 1);
    assert_eq!(result.receipts[0].attempt_id, attempt_id);
    assert!(result.outcome.is_none());
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 1);
    assert!(
        restarted
            .decisions(&c.recipient, Default::default())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    let returned = restarted
        .handoff_options(&c.sender, c.task, "")
        .await
        .unwrap();
    assert_eq!(
        returned["progress"]["status"],
        if revised { "expired" } else { "revoked" }
    );
    assert!(!returned.to_string().contains("ENG-7"));
    assert!(!returned.to_string().contains(&child.to_string()));
    assert!(
        restarted
            .fulfill_commitment(&c.sender, c.promise, if revised { 2 } else { 1 })
            .await
            .is_err()
    );
    assert_eq!(
        restarted.commitments(&c.sender).await.unwrap()[0].seat_id,
        c.source
    );
}
