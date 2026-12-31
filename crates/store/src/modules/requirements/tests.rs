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
    // A direct submission also wrote its intake receipt before migration 167.
    let input_digest = openemployee_domain::sha256(&openemployee_domain::canonical_json(&json!([
        seat,
        task.title,
        {}
    ])));
    sqlx::query(
        "INSERT INTO intake(provider,connection,event_id,input_digest,task_id)
        VALUES('direct',$1,'prior-charge',$2,$3)",
    )
    .bind(admin.id())
    .bind(input_digest)
    .bind(task.id)
    .execute(&pool)
    .await
    .unwrap();
    let unknown = crate::tests::prior_task(&pool, &admin, seat, "Missing origin").await;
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
    let pending = async |id: Uuid, revision: i64| {
        let digest = effect.digest(id, revision, 1);
        let proposal = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO proposals (id,task_id,revision,policy_revision,digest,effect,state)
        VALUES ($1,$2,$3,1,$4,$5,'proposed')",
        )
        .bind(proposal)
        .bind(id)
        .bind(revision)
        .bind(&digest)
        .bind(json!(effect))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE tasks SET state='waiting_approval' WHERE id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        (proposal, digest)
    };
    let (proposal, digest) = pending(task.id, task.revision).await;
    let (orphan, unbound) = pending(unknown.id, unknown.revision).await;
    sqlx::query("INSERT INTO history(actor_id,task_id,event,detail) VALUES ($1,$2,'module.ledger_calculated',$3)")
        .bind(admin.id).bind(task.id).bind(json!({"name":"charges"})).execute(&pool).await.unwrap();
    let current = Store::from_pool(pool.clone()).await.unwrap();
    // Preserving a direct approval cannot grandfather a missing origin.
    assert!(
        current
            .detail(&admin, unknown.id)
            .await
            .unwrap()
            .review
            .is_none()
    );
    assert!(current.approve(&admin, orphan, &unbound).await.is_err());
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
