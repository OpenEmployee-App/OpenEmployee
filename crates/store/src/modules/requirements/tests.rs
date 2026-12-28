use super::*;
use crate::{MIGRATOR, Step};
use sqlx::migrate::Migrator;

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable Postgres"]
async fn populated_upgrade_preserves_roles_and_old_approval_digests_without_inventing_a_dependency(
    pool: sqlx::PgPool,
) {
    Migrator {
        migrations: MIGRATOR
            .iter()
            .filter(|m| m.version < 167)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    }
    .run(&pool)
    .await
    .unwrap();
    let old = Store { pool: pool.clone() };
    let fixture = old.seed_fixture().await.unwrap();
    let admin = old.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let task = crate::tests::prior_task(&pool, &admin, seat, "Match pre-upgrade charge").await;
    let effect = openemployee_domain::Effect {
        capability: "fixture.record.put".into(),
        target: openemployee_domain::Target {
            connection: Uuid::from_u128(0xf102),
            resource: "demo/billing/prior".into(),
        },
        arguments: [
            ("field".to_string(), json!("status")),
            ("value".to_string(), json!("matched")),
            ("expected_revision".to_string(), json!(0)),
        ]
        .into_iter()
        .collect(),
    };
    let digest = effect.digest(task.id, task.revision, 1);
    let proposal = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO proposals (id,task_id,revision,policy_revision,digest,effect,state)
        VALUES ($1,$2,$3,1,$4,$5,'proposed')",
    )
    .bind(proposal)
    .bind(task.id)
    .bind(task.revision)
    .bind(&digest)
    .bind(json!(effect))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE tasks SET state='waiting_approval' WHERE id=$1")
        .bind(task.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO history(actor_id,task_id,event,detail) VALUES ($1,$2,'module.ledger_calculated',$3)")
        .bind(admin.id).bind(task.id).bind(json!({"name":"charges"})).execute(&pool).await.unwrap();
    let current = Store::from_pool(pool.clone()).await.unwrap();
    assert!(
        current
            .transform_requirements(&admin, task.id)
            .await
            .unwrap()
            .required
            .is_empty()
    );
    let review = current
        .detail(&admin, task.id)
        .await
        .unwrap()
        .review
        .unwrap();
    assert_eq!(review.digest, digest);
    current.approve(&admin, proposal, &digest).await.unwrap();
    assert!(
        matches!(current.fixture_step().await.unwrap(),Step::Verified{task_id,..} if task_id==task.id)
    );
}
