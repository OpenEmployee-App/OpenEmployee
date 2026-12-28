use super::*;
use openemployee_domain::Target;
use openemployee_store::{Preparation, ProviderResult, Revocable};

// Let the real provider and the executor's last authority check succeed.
// Only the transaction publishing the receipt can see this later withdrawal.
async fn withdraw_before_commit(pool: sqlx::PgPool, write: bool) {
    let (run, _, writes) = zendesk(pool).await;
    let store = &run.store;
    if write {
        run.verified().await;
        run.approve().await;
    }
    let lease = store.claim_live().await.unwrap().unwrap();
    let proposal = if write {
        store.pending_proposal(&lease).await.unwrap().unwrap()
    } else {
        store.plan_live(&lease).await.unwrap();
        store
            .propose(
                &lease,
                Effect {
                    capability: "support.case.read".into(),
                    target: Target {
                        connection: run.connection,
                        resource: "52".into(),
                    },
                    arguments: Default::default(),
                },
            )
            .await
            .unwrap()
    };
    let Preparation::Dispatch(permit) = store.prepare_live(&lease, proposal).await.unwrap() else {
        panic!("expected a prepared ticket operation");
    };
    let attempt_id = permit.id();
    let result = run
        .runtime
        .exchange(store, &lease, &permit, Some(&run.key))
        .await;
    assert!(matches!(result, ProviderResult::Verified { .. }));
    store.recheck_record(&lease, &permit).await.unwrap();
    store
        .revoke(&run.admin, Revocable::Connection, run.connection)
        .await
        .unwrap();
    let task_id = run.task;
    let expected = if write {
        Step::Reconciliation {
            task_id,
            attempt_id,
        }
    } else {
        Step::Held { task_id }
    };
    assert_eq!(
        store.finish_live(&lease, *permit, result).await.unwrap(),
        expected
    );
    assert_eq!(run.step().await, Step::Idle);
    let detail = store.detail(&run.admin, task_id).await.unwrap();
    assert_eq!(
        detail.task.state,
        if write {
            "needs_reconciliation"
        } else {
            "waiting"
        }
    );
    assert_eq!(detail.receipts.len(), usize::from(write));
    assert!(detail.receipts.iter().all(|r| r.attempt_id != attempt_id));
    assert_eq!(writes.lock().unwrap().len(), usize::from(write));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn withdrawn_read_is_held_before_the_receipt_commit(pool: sqlx::PgPool) {
    withdraw_before_commit(pool, false).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn withdrawn_write_retains_its_prior_observation_and_needs_reconciliation(
    pool: sqlx::PgPool,
) {
    withdraw_before_commit(pool, true).await;
}
