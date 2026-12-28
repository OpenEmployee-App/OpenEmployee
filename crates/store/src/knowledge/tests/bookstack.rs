use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable Postgres"]
async fn upgrade_holds_legacy_bookstack_includes_until_a_fresh_scan_and_read(pool: sqlx::PgPool) {
    use sqlx::migrate::Migrator;
    Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version <= 171)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    }
    .run(&pool)
    .await
    .unwrap();
    let (store, owner, _, _) = setup(pool.clone()).await;
    let key = source_keyring();
    let select = async |provider: &str, external_id: &str| {
        let source = store
            .register_knowledge_source(
                &owner,
                NewSource {
                    provider: provider.into(),
                    label: format!("Library {external_id}"),
                    endpoint: format!("https://books{external_id}.example.org/api"),
                    index_credential: Some("scan-only".into()),
                },
                Some(&key),
            )
            .await
            .unwrap();
        let collection = store
            .select_source(
                &owner,
                source,
                SelectSource {
                    label: format!("Library {external_id}"),
                    external_id: external_id.into(),
                    synchronized: true,
                },
            )
            .await
            .unwrap();
        (source, collection)
    };
    let (source, book) = select("bookstack", "42").await;
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(owner.id)
        .execute(&pool)
        .await
        .unwrap();
    store
        .bind_source_identity(
            &owner,
            source,
            BindSource {
                principal_id: owner.id,
                subject: "reader".into(),
                credential: "read-only".into(),
                expires_at: Utc::now() + Duration::hours(1),
            },
            &key,
        )
        .await
        .unwrap();
    let page = doc("31", "expanded", "ExternalRoom and local text");
    let initial = store.claim_scan().await.unwrap().unwrap();
    store
        .finish_scan(&initial, &key, vec![page.clone()], Some("old-continuation"))
        .await
        .unwrap();
    let access = store
        .source_access(&owner, source, Some(book))
        .await
        .unwrap();
    let prove = async |permit: &SourceAccess, item: &KnowledgeDocument| {
        let read = store
            .begin_source_read(&owner, permit, &item.external_id, &item.source_revision)
            .await
            .unwrap();
        assert!(
            store
                .confirm_source_read(&owner, permit, read, item)
                .await
                .unwrap()
        );
    };
    prove(&access, &page).await;
    let previous = store
        .search_knowledge(&owner, query("ExternalRoom"))
        .await
        .unwrap()
        .remove(0);
    sqlx::query("UPDATE knowledge_sync SET due_at=clock_timestamp() WHERE collection_id=$1")
        .bind(book)
        .execute(&pool)
        .await
        .unwrap();
    let stale = store.claim_scan().await.unwrap().unwrap();
    assert!(stale.cursor(&key).unwrap().is_some());
    let (_, paused) = select("bookstack", "51").await;
    store
        .manage_sync(&owner, paused, 1, true, false)
        .await
        .unwrap();
    let (_, other) = select("outline", "68").await;
    store
        .manage_sync(&owner, other, 1, true, false)
        .await
        .unwrap();
    let (_, throttled) = select("bookstack", "73").await;
    sqlx::query("UPDATE knowledge_sync SET state='throttled', failures=1, due_at=now()+interval '1 hour' WHERE collection_id=$1")
        .bind(throttled).execute(&pool).await.unwrap();
    let deadline = store.sync_status(&owner, throttled).await.unwrap().due_at;
    crate::MIGRATOR.run(&pool).await.unwrap();
    let status = store.sync_status(&owner, book).await.unwrap();
    assert!(status.refresh_required && !status.active && !status.paused);
    assert_eq!(status.pages, 0);
    let paused = store.sync_status(&owner, paused).await.unwrap();
    assert!(paused.paused && paused.refresh_required);
    let other = store.sync_status(&owner, other).await.unwrap();
    assert!(other.paused && !other.refresh_required && other.generation == 2);
    let throttled = store.sync_status(&owner, throttled).await.unwrap();
    assert!(throttled.refresh_required && throttled.state == "throttled");
    assert_eq!(throttled.due_at, deadline);
    assert!(store.finish_scan(&stale, &key, vec![], None).await.is_err());
    assert!(
        store
            .checked_citation(&owner, previous.citation_id)
            .await
            .is_err()
    );
    assert!(
        store
            .source_access(&owner, source, Some(book))
            .await
            .is_err()
    );
    let fresh = store.claim_scan().await.unwrap().unwrap();
    assert_eq!(fresh.collection_id, book);
    assert!(fresh.cursor(&key).unwrap().is_none());
    let local = doc("31", "stored", "LocalOnly text");
    store
        .finish_scan(&fresh, &key, vec![local.clone()], None)
        .await
        .unwrap();
    assert!(
        !store
            .sync_status(&owner, book)
            .await
            .unwrap()
            .refresh_required
    );
    assert!(
        store
            .search_knowledge(&owner, query("LocalOnly"))
            .await
            .unwrap()
            .is_empty()
    );
    let current = store
        .source_access(&owner, source, Some(book))
        .await
        .unwrap();
    prove(&current, &local).await;
    assert_eq!(
        store
            .search_knowledge(&owner, query("LocalOnly"))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        store
            .search_knowledge(&owner, query("ExternalRoom"))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .checked_citation(&owner, previous.citation_id)
            .await
            .is_err()
    );
}
