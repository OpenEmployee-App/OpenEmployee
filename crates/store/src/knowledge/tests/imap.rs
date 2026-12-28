use super::*;

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable Postgres"]
async fn rejected_mail_login_fences_other_messages_and_pending_reads_but_not_a_replacement(
    pool: sqlx::PgPool,
) {
    let (store, owner, reader, _) = setup(pool).await;
    let key = source_keyring();
    let source = store
        .register_knowledge_source(
            &owner,
            NewSource {
                label: "Shared inbox".into(),
                endpoint: "imaps://mail.example.org".into(),
                provider: "imap".into(),
                index_credential: Some("index-only".into()),
            },
            Some(&key),
        )
        .await
        .unwrap();
    let inbox = store
        .select_source(
            &owner,
            source,
            SelectSource {
                external_id: "INBOX".into(),
                label: "Team".into(),
                synchronized: true,
            },
        )
        .await
        .unwrap();
    store
        .set_collection_grant(&owner, inbox, 1, reader.id, Some(read(reader.id)))
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=ANY($1)")
        .bind([owner.id, reader.id].as_slice())
        .execute(store.postgres())
        .await
        .unwrap();
    let bind = async |who: &Human, secret: &str| {
        store
            .bind_source_identity(
                who,
                source,
                BindSource {
                    principal_id: who.id,
                    subject: "team".into(),
                    credential: secret.into(),
                    expires_at: Utc::now() + Duration::hours(1),
                },
                &key,
            )
            .await
            .unwrap();
        store.source_access(who, source, Some(inbox)).await.unwrap()
    };
    let access = bind(&reader, "reader").await;
    let separate = bind(&owner, "owner").await;
    let one = doc("42:1", "r1", "First notice");
    let two = doc("42:2", "r2", "Second notice");
    let scan = store.claim_scan().await.unwrap().unwrap();
    store
        .finish_scan(&scan, &key, vec![one.clone(), two.clone()], None)
        .await
        .unwrap();
    let prove = async |who: &Human, permit: &SourceAccess| {
        for record in [&one, &two] {
            let check = store
                .begin_source_read(who, permit, &record.external_id, &record.source_revision)
                .await
                .unwrap();
            assert!(
                store
                    .confirm_source_read(who, permit, check, record)
                    .await
                    .unwrap()
            );
        }
    };
    prove(&reader, &access).await;
    prove(&owner, &separate).await;
    let visible = async |who: &Human| {
        store
            .search_knowledge(who, query("notice"))
            .await
            .unwrap()
            .len()
    };
    assert_eq!(visible(&reader).await, 2);
    let hit = store
        .search_knowledge(&reader, query("notice"))
        .await
        .unwrap()
        .remove(0);
    assert!(
        store
            .citation_mailbox(&reader, &hit)
            .await
            .unwrap()
            .as_ref()
            == Some(&access)
    );
    assert!(matches!(
        store.citation_mailbox(&owner, &hit).await,
        Err(Error::NotFound)
    ));
    let pending = store
        .begin_source_read(&reader, &access, "42:1", "r1")
        .await
        .unwrap();
    assert_eq!(visible(&reader).await, 1);
    store.reject_imap_login(&access).await.unwrap();
    assert_eq!(visible(&reader).await, 0);
    assert_eq!(visible(&owner).await, 2);
    assert!(matches!(
        store
            .confirm_source_read(&reader, &access, pending, &one)
            .await,
        Err(Error::Denied)
    ));
    let replacement = bind(&reader, "replacement").await;
    assert_eq!(visible(&reader).await, 0);
    prove(&reader, &replacement).await;
    assert!(matches!(
        store.citation_mailbox(&reader, &hit).await,
        Err(Error::NotFound)
    ));
    store.reject_imap_login(&access).await.unwrap();
    assert_eq!(visible(&reader).await, 2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM history WHERE event='knowledge.imap_login_rejected'"
        )
        .fetch_one(store.postgres())
        .await
        .unwrap(),
        1
    );
}
