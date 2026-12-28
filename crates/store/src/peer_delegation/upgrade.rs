use super::*;
use sqlx::migrate::Migrator;

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn upgrade_retains_unchanged_promises_and_expires_ambiguous_handoffs(pool: sqlx::PgPool) {
    Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version < 144)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    }
    .run(&pool)
    .await
    .unwrap();
    let store = Store { pool: pool.clone() };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let (source, destination) = (fixture.seats[0], fixture.seats[1]);
    let mut expected = Vec::new();
    for (key, state, revision, keep) in [
        ("planned", "planned", 1_i64, true),
        ("sent", "communicated", 2, true),
        ("changed", "planned", 2, false),
        ("restored", "communicated", 4, false),
        ("cancelled", "withdrawn", 2, false),
    ] {
        let task = crate::tests::prior_task(&pool, &admin, source, key).await;
        let commitment = store
            .create_commitment(
                &admin,
                task.id,
                "Prepare account",
                Utc::now() + chrono::Duration::days(1),
            )
            .await
            .unwrap();
        let id = Uuid::new_v4();
        let offer = Offer {
            id,
            revision: task.revision,
            commitment_id: commitment.id,
            destination,
            source_duty: "schedule".into(),
            recipient_duty: "access".into(),
            title: "Check the ticket".into(),
            instruction: "Confirm access".into(),
            capability: "tracker.issue.read".into(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        };
        sqlx::query(
            "INSERT INTO peer_delegations(id,task_id,task_revision,commitment_id,
            source_seat,source_principal,source_owner,source_role,source_policy,
            destination,recipient_principal,recipient_role,recipient_policy,offer,digest,expires_at)
            SELECT $1,$2,1,$3,s.id,s.principal_id,$4,s.role_digest,s.policy_revision,
              r.id,r.principal_id,r.role_digest,r.policy_revision,$5,'prior terms',$6
            FROM seats s,seats r WHERE s.id=$7 AND r.id=$8",
        )
        .bind(id)
        .bind(task.id)
        .bind(commitment.id)
        .bind(admin.id())
        .bind(Json(&offer))
        .bind(offer.expires_at)
        .bind(source)
        .bind(destination)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE commitments SET state=$2,revision=$3 WHERE id=$1")
            .bind(commitment.id)
            .bind(state)
            .bind(revision)
            .execute(&pool)
            .await
            .unwrap();
        expected.push((id, keep, state, revision));
    }
    crate::MIGRATOR.run(&pool).await.unwrap();
    for (id, keep, state, revision) in expected {
        let actual: (bool, String, i64) = sqlx::query_as(
            "SELECT d.expires_at>clock_timestamp(),c.state,c.revision
             FROM peer_delegations d JOIN commitments c ON c.id=d.commitment_id
             WHERE d.id=$1 AND d.digest='prior terms' AND d.revoked_at IS NULL",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(actual, (keep, state.to_string(), revision));
    }
}
