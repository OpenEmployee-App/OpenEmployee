use anyhow::{Context, ensure};
use openemployee_store::{Step, Store};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

// Demo commands drive their own replay queue. Keep a second command or
// fixture poller out of the gaps between the cycle's committed steps.
pub(super) async fn reserve(store: &Store) -> anyhow::Result<Transaction<'static, Postgres>> {
    let mut guard = store.postgres().begin().await?;
    let acquired: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('oe:fixture-demo',0))",
    )
    .fetch_one(&mut *guard)
    .await?;
    ensure!(
        acquired,
        "Demo stopped: fixture queue busy. Wait for the other demo or fixture step to finish."
    );
    Ok(guard)
}

pub(super) async fn poll(store: &Store) -> Result<Step, openemployee_store::Error> {
    let mut guard = store.postgres().begin().await?;
    let available: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock_shared(hashtextextended('oe:fixture-demo',0))",
    )
    .fetch_one(&mut *guard)
    .await?;
    if !available {
        return Ok(Step::Idle);
    }
    store.fixture_step().await
}

pub async fn run(store: &Store) -> anyhow::Result<Vec<Value>> {
    let _guard = reserve(store).await?;
    let fixture = store.start_fixture_demo().await?;
    let admin = store.authenticate(&fixture.admin_token).await?;
    let profiles = store.directory(&admin).await?;
    let mut reports = Vec::new();
    for seat in fixture.seats {
        let profile = profiles
            .iter()
            .find(|profile| profile.id == seat)
            .context("fixture seat missing")?;
        let key = Uuid::new_v4().simple().to_string();
        let task = store
            .submit(
                &admin,
                seat,
                &format!("Verify {}", profile.name),
                json!({
                    "resource":format!("demo/{}/{key}",profile.role),
                    "field":"status",
                    "value":"complete",
                    "expected_revision":0
                }),
                &key,
            )
            .await?;
        ensure!(
            store.fixture_step().await? == Step::AwaitingApproval { task_id: task.id },
            "unexpected pending work; use a fresh fixture database or finish the earlier task"
        );
        let review = store
            .detail(&admin, task.id)
            .await?
            .review
            .context("fixture review missing")?;
        store.approve(&admin, review.id, &review.digest).await?;
        let step = store.fixture_step().await?;
        ensure!(
            matches!(step,Step::Verified{task_id,..} if task_id==task.id),
            "fixture did not verify"
        );
        let detail = store.detail(&admin, task.id).await?;
        reports.push(json!({"role":profile.role,"task":detail.task,"receipts":detail.receipts}));
    }
    Ok(reports)
}
