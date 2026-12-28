use super::*;
use crate::MIGRATOR;
use sqlx::PgPool;

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable Postgres"]
async fn an_erased_reader_token_does_not_need_a_backup_key(pool: PgPool) {
    // The refresh service clears the ciphertext and expires a grant on
    // reconnect, but the identity itself may not have been revoked.
    sqlx::raw_sql(
        "CREATE TABLE connections(id uuid PRIMARY KEY, secret bytea);
         CREATE TABLE knowledge_identities(id uuid PRIMARY KEY, secret bytea NOT NULL,
             revoked_at timestamptz, expires_at timestamptz NOT NULL);
         INSERT INTO knowledge_identities VALUES
             (gen_random_uuid(),''::bytea, NULL, now()-interval '1 day'),
             (gen_random_uuid(),''::bytea, now(), now()+interval '1 day');",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(preflight(&pool, None).await.unwrap(), None);
    sqlx::query("UPDATE knowledge_identities SET expires_at=now()+interval '1 day' WHERE revoked_at IS NULL")
        .execute(&pool).await.unwrap();
    assert!(
        preflight(&pool, Some(&Keyring(Keyring::generate())))
            .await
            .is_err()
    );
}

async fn preflight(pool: &PgPool, key: Option<&Keyring>) -> Result<Option<String>, Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let result = Keyring::verify_snapshot(&mut tx, key).await;
    tx.rollback().await?;
    result
}

#[sqlx::test(migrator = "MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn verifies_beyond_first_batch_and_rejects_mixed_keys(pool: PgPool) {
    let right = Keyring(Keyring::generate());
    let other = Keyring(Keyring::generate());
    assert_eq!(preflight(&pool, None).await.unwrap(), None);
    for i in 1..=129 {
        let id = Uuid::from_u128(i);
        sqlx::query("INSERT INTO model_profiles(id,profile,secret) VALUES($1,'{}',$2)")
            .bind(id)
            .bind(right.seal("model", id, "test credential").unwrap())
            .execute(&pool)
            .await
            .unwrap();
    }
    assert!(preflight(&pool, None).await.is_err());
    assert!(preflight(&pool, Some(&other)).await.is_err());
    assert!(preflight(&pool, Some(&right)).await.unwrap().is_some());
    let id = Uuid::from_u128(130);
    sqlx::query("INSERT INTO model_profiles(id,profile,secret) VALUES($1,'{}',$2)")
        .bind(id)
        .bind(other.seal("model", id, "different credential").unwrap())
        .execute(&pool)
        .await
        .unwrap();
    assert!(preflight(&pool, Some(&right)).await.is_err());
    assert!(preflight(&pool, Some(&other)).await.is_err());
}

#[sqlx::test(migrator = "MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn distinguishes_receiver_and_generic_connector_bindings(pool: PgPool) {
    let key = Keyring(Keyring::generate());
    for scope in ["connector", "mattermost/test-digest"] {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO connections(id,provider,label,endpoint,secret)
                    VALUES($1,'mattermost','Fixture','https://example.invalid',$2)",
        )
        .bind(id)
        .bind(key.seal(scope, id, "test token").unwrap())
        .execute(&pool)
        .await
        .unwrap();
        if scope != "connector" {
            sqlx::query(
                "INSERT INTO mattermost_ingress(connection_id,remote_team,bot_id,digest)
                        VALUES($1,'test','test','test-digest')",
            )
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        }
    }
    assert!(preflight(&pool, Some(&key)).await.unwrap().is_some());
    sqlx::query("UPDATE mattermost_ingress SET digest='other-registration'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(preflight(&pool, Some(&key)).await.is_err());
}
