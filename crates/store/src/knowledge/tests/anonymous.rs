use super::*;

fn source(provider: &str, credential: Option<&str>) -> NewSource {
    NewSource {
        provider: provider.into(),
        endpoint: "http://127.0.0.1:1".into(),
        label: "Reference".into(),
        index_credential: credential.map(str::to_owned),
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn public_sources_refuse_secrets_at_registration_and_replay(pool: sqlx::PgPool) {
    let (store, admin, _, _) = setup(pool).await;
    let key = source_keyring();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(admin.id())
        .execute(store.postgres())
        .await
        .unwrap();
    for provider in ["wikipedia", "web", "google.sites"] {
        let request = Uuid::new_v4();
        let invalid = store
            .register_knowledge_source_once(
                &admin,
                source(provider, Some("fixture-index")),
                Some(&key),
                Some(request),
            )
            .await;
        assert!(matches!(invalid, Err(Error::Invalid(_))), "{provider}");
        assert_eq!(
            store.source_registration(&admin, request).await.unwrap(),
            None
        );
        let id = store
            .register_knowledge_source_once(&admin, source(provider, None), None, Some(request))
            .await
            .unwrap();
        let changed = store
            .register_knowledge_source_once(
                &admin,
                source(provider, Some("fixture-other")),
                Some(&key),
                Some(request),
            )
            .await;
        assert!(changed.is_err());
        assert_eq!(
            store
                .register_knowledge_source_once(&admin, source(provider, None), None, Some(request))
                .await
                .unwrap(),
            id
        );
        let access = store.source_access(&admin, id, None).await.unwrap();
        assert!(access.credential(None).unwrap().is_empty());
        let personal = BindSource {
            principal_id: admin.id(),
            subject: "fixture".into(),
            credential: "fixture-reader".into(),
            expires_at: Utc::now() + Duration::hours(1),
        };
        assert!(matches!(
            store.bind_source_identity(&admin, id, personal, &key).await,
            Err(Error::Denied)
        ));
        let mut restored = access;
        let identity = Uuid::new_v4();
        restored.identity = Some(identity);
        restored.secret = Some(
            key.seal_extension("knowledge.identity", identity, "fixture-reader")
                .unwrap(),
        );
        assert!(matches!(
            restored.credential(Some(&key)),
            Err(Error::Denied)
        ));
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn public_source_scan_cannot_use_a_restored_secret_or_commit_after_a_change(
    pool: sqlx::PgPool,
) {
    let (store, admin, _, _) = setup(pool).await;
    let key = source_keyring();
    let id = store
        .register_knowledge_source(&admin, source("wikipedia", None), None)
        .await
        .unwrap();
    let collection = store
        .select_source(
            &admin,
            id,
            SelectSource {
                external_id: "0".into(),
                label: "Main".into(),
                synchronized: true,
            },
        )
        .await
        .unwrap();
    let old = store.claim_scan().await.unwrap().unwrap();
    assert!(old.credential(&key).unwrap().is_empty());
    sqlx::query("UPDATE knowledge_sources SET index_secret=$2 WHERE connection_id=$1")
        .bind(id)
        .bind(
            key.seal_extension("knowledge.index", id, "fixture-index")
                .unwrap(),
        )
        .execute(store.postgres())
        .await
        .unwrap();
    assert!(store.check_scan(&old).await.is_err());
    assert!(
        store
            .finish_scan(&old, &key, vec![doc("1", "1", "Stale")], None)
            .await
            .is_err()
    );
    sqlx::query("UPDATE knowledge_sync SET lease_until=clock_timestamp()-interval '1 second' WHERE collection_id=$1")
        .bind(collection).execute(store.postgres()).await.unwrap();
    let stale = store.claim_scan().await.unwrap().unwrap();
    assert!(matches!(stale.credential(&key), Err(Error::Denied)));
    assert_eq!(
        store.sync_status(&admin, collection).await.unwrap().indexed,
        0
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn rotated_private_source_credentials_fence_inflight_work(pool: sqlx::PgPool) {
    let (store, admin, _, _) = setup(pool).await;
    let key = source_keyring();
    let id = store
        .register_knowledge_source(&admin, source("mediawiki", Some("fixture-a")), Some(&key))
        .await
        .unwrap();
    let collection = store
        .select_source(
            &admin,
            id,
            SelectSource {
                external_id: "0".into(),
                label: "Main".into(),
                synchronized: true,
            },
        )
        .await
        .unwrap();
    let old = store.claim_scan().await.unwrap().unwrap();
    assert_eq!(old.credential(&key).unwrap().as_str(), "fixture-a");
    sqlx::query("UPDATE knowledge_sources SET index_secret=$2 WHERE connection_id=$1")
        .bind(id)
        .bind(
            key.seal_extension("knowledge.index", id, "fixture-b")
                .unwrap(),
        )
        .execute(store.postgres())
        .await
        .unwrap();
    assert!(store.check_scan(&old).await.is_err());
    assert!(
        store
            .finish_scan(&old, &key, vec![doc("1", "1", "Stale")], None)
            .await
            .is_err()
    );
    assert!(store.fail_scan(&old, "denied", None).await.is_err());
    sqlx::query("UPDATE knowledge_sync SET lease_until=clock_timestamp()-interval '1 second' WHERE collection_id=$1")
        .bind(collection).execute(store.postgres()).await.unwrap();
    let new = store.claim_scan().await.unwrap().unwrap();
    assert_eq!(new.credential(&key).unwrap().as_str(), "fixture-b");
    store.check_scan(&new).await.unwrap();
    assert_eq!(
        store.sync_status(&admin, collection).await.unwrap().indexed,
        0
    );
}
