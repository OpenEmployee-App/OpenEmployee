use super::*;
use crate::entitlement::tests::{claims, issue, signer};
use chrono::Duration;
use openemployee_store::Store;
use serde_json::json;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn corrected_terms_preserve_eligible_work_without_reviving_old_authority(pool: PgPool) {
    let core = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = core.seed_fixture().await.unwrap();
    let admin = core.authenticate(&fixture.admin_token).await.unwrap();
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier.clone())
        .await
        .unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    let mut term = claims(org, Utc::now());
    let task = core
        .submit(
            &admin,
            fixture.seats[0],
            "Check delivery date",
            json!({}),
            "term-gap",
        )
        .await
        .unwrap();

    // Periods are issuer inputs. The application should preserve exact UTC
    // instants, including an irregular correction after a longer interval.
    for (index, span) in [
        Duration::days(14),
        Duration::days(31),
        Duration::days(365),
        Duration::days(1096),
        Duration::days(47) + Duration::seconds(123),
    ]
    .into_iter()
    .enumerate()
    {
        term.revision = index as u32 + 1;
        term.valid_until = term.valid_from + span;
        let installed = licenses.import(&issue(&issuer, &term)).await.unwrap();
        assert_eq!(installed.effective.as_ref(), Some(&term));
        assert!(installed.pending.is_none());
        assert_eq!(licenses.require().await.unwrap(), term);
    }

    let mut future = term.clone();
    future.revision += 1;
    future.valid_from = term.valid_until;
    future.valid_until = future.valid_from + Duration::days(31);
    let renewal = issue(&issuer, &future);
    let pending = licenses.import(&renewal).await.unwrap();
    assert_eq!(pending.effective.as_ref(), Some(&term));
    assert_eq!(pending.pending.as_ref(), Some(&future));
    let mut invalid = term.clone();
    invalid.revision += 2;
    invalid.organization_id = Uuid::new_v4();
    assert!(matches!(
        licenses.import(&issue(&issuer, &invalid)).await,
        Err(Error::Invalid(Invalid::Organization))
    ));
    invalid.organization_id = org;
    invalid.valid_until = Utc::now() - Duration::minutes(1);
    assert!(matches!(
        licenses.import(&issue(&issuer, &invalid)).await,
        Err(Error::Invalid(Invalid::Expired))
    ));
    let reopened = Licenses::open(pool.clone(), verifier.clone())
        .await
        .unwrap();
    let unchanged = reopened.status().await.unwrap();
    assert_eq!(unchanged.effective.as_ref(), Some(&term));
    assert_eq!(unchanged.pending.as_ref(), Some(&future));

    let lease = core.claim().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), task.id);
    term.revision += 2;
    term.valid_until = Utc::now() + Duration::seconds(5);
    let correction = issue(&issuer, &term);
    let shortened = reopened.import(&correction).await.unwrap();
    assert_eq!(shortened.effective.as_ref(), Some(&term));
    assert!(shortened.pending.is_none());
    assert_eq!(licenses.require().await.unwrap(), term);
    let remaining = term.valid_until - Utc::now();
    tokio::time::sleep(remaining.to_std().unwrap_or_default()).await;
    assert!(matches!(licenses.require().await, Err(Error::Inactive)));
    assert!(matches!(
        licenses.import(&correction).await,
        Err(Error::Invalid(Invalid::Expired))
    ));

    // A previously downloaded future file cannot undo the correction, even
    // after reopening the installation or reaching its original start date.
    let restored = Licenses::open(pool, verifier).await.unwrap();
    let duplicate = restored.import(&renewal).await.unwrap();
    assert_eq!(duplicate.state, State::Expired);
    assert!(duplicate.pending.is_none());
    assert_eq!(
        restored.status_at(future.valid_from).await.unwrap().state,
        State::Expired
    );
    let local = core.authenticate(&fixture.admin_token).await.unwrap();
    core.wait_until(&lease, Utc::now() + Duration::hours(2))
        .await
        .unwrap();
    let checkpoint = core.detail(&local, task.id).await.unwrap().task;
    assert_eq!(checkpoint.state, "waiting");

    term.revision += 1;
    term.valid_until = Utc::now() + Duration::days(31);
    restored.import(&issue(&issuer, &term)).await.unwrap();
    assert_eq!(licenses.require().await.unwrap(), term);
    let after = core.detail(&local, task.id).await.unwrap().task;
    assert_eq!(after.state, "waiting");
    assert_eq!(after.revision, checkpoint.revision);
    assert!(core.claim().await.unwrap().is_none());
}
