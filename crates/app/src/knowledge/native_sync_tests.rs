use super::*;
use openemployee_connectors::{Access, Document};
use openemployee_store::{BindSource, Error, NewSource, SelectSource};

async fn exercise(
    pool: sqlx::PgPool,
    provider: &str,
    endpoint: &str,
    scope: &str,
    item: &str,
    credential: Option<&str>,
) {
    let db = Store::from_pool(pool).await.unwrap();
    let token = db.bootstrap("Example", "Owner").await.unwrap();
    let owner = db.authenticate(&token).await.unwrap();
    let key = notion_tests::keyring();
    let source = db
        .register_knowledge_source(
            &owner,
            NewSource {
                provider: provider.into(),
                label: "Edition".into(),
                endpoint: endpoint.into(),
                index_credential: credential.map(str::to_owned),
            },
            Some(&key),
        )
        .await
        .unwrap();
    let collection = db
        .select_source(
            &owner,
            source,
            SelectSource {
                external_id: scope.into(),
                label: "Operations".into(),
                synchronized: true,
            },
        )
        .await
        .unwrap();
    if let Some(secret) = credential {
        sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
            .bind(owner.id())
            .execute(db.postgres())
            .await
            .unwrap();
        db.bind_source_identity(
            &owner,
            source,
            BindSource {
                principal_id: owner.id(),
                subject: "reader".into(),
                credential: secret.into(),
                expires_at: Utc::now() + chrono::Duration::hours(1),
            },
            &key,
        )
        .await
        .unwrap();
    }
    // Exercise the store's commit and rejection boundary directly. The SDK
    // uses its own TLS and mount fixtures; this test starts no provider.
    let doc = sync::normalize(
        Document {
            id: item.into(),
            collection: scope.into(),
            title: "Procedure".into(),
            text: "Renewal terms".into(),
            revision: "current".into(),
            access: Access::Revalidate,
            updated_at: None,
            url: None,
        },
        scope,
    )
    .unwrap();
    let initial = db.claim_scan().await.unwrap().unwrap();
    if credential.is_none() {
        assert!(matches!(
            db.finish_scan(&initial, &key, vec![], None).await,
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            db.finish_scan(&initial, &key, vec![doc.clone()], Some("next"))
                .await,
            Err(Error::Invalid(_))
        ));
        let mut wrong = doc.clone();
        wrong.external_id = "different".into();
        assert!(matches!(
            db.finish_scan(&initial, &key, vec![wrong], None).await,
            Err(Error::Invalid(_))
        ));
    }
    db.finish_scan(&initial, &key, vec![doc.clone()], None)
        .await
        .unwrap();
    let before = db.sync_status(&owner, collection).await.unwrap();
    assert_eq!((before.state.as_str(), before.indexed), ("current", 1));
    let permit = db
        .source_access(&owner, source, Some(collection))
        .await
        .unwrap();
    for (n, reason) in ["denied", "missing", "cursor_expired"]
        .into_iter()
        .enumerate()
    {
        let reopened = Store::from_pool(db.postgres().clone()).await.unwrap();
        let proof = reopened
            .begin_source_read(&owner, &permit, item, "current")
            .await
            .unwrap();
        let pending = if n == 0 {
            assert!(
                reopened
                    .confirm_source_read(&owner, &permit, proof, &doc)
                    .await
                    .unwrap()
            );
            assert_eq!(
                db.readable_source_items(&owner, &permit, &[item])
                    .await
                    .unwrap()
                    .len(),
                1
            );
            None
        } else {
            Some(proof)
        };
        sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
            .bind(collection)
            .execute(db.postgres())
            .await
            .unwrap();
        let scan = db.claim_scan().await.unwrap().unwrap();
        assert_eq!(scan.collection_id, collection);
        assert!(scan.checks_departures());
        assert!(db.finish_scan(&scan, &key, vec![], None).await.is_err());
        db.fail_scan(&scan, reason, None).await.unwrap();
        if let Some(proof) = pending {
            assert!(
                !reopened
                    .confirm_source_read(&owner, &permit, proof, &doc)
                    .await
                    .unwrap()
            );
        }
        assert!(
            db.readable_source_items(&owner, &permit, &[item])
                .await
                .unwrap()
                .is_empty()
        );
        let status = reopened.sync_status(&owner, collection).await.unwrap();
        assert_eq!(
            (status.state.as_str(), status.indexed, status.removed),
            (reason, 1, 0)
        );
        assert_eq!(status.completed_at, before.completed_at);
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn web_requires_one_page_and_revokes_reader_proofs(pool: sqlx::PgPool) {
    exercise(
        pool,
        "web",
        "https://handbook.example.org/terms",
        "page",
        "content",
        None,
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn google_sites_requires_one_page_and_revokes_reader_proofs(pool: sqlx::PgPool) {
    exercise(
        pool,
        "google.sites",
        "https://sites.google.com/view/acme/home",
        "page",
        "content",
        None,
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn imap_requires_message_evidence_and_revokes_reader_proofs(pool: sqlx::PgPool) {
    exercise(
        pool,
        "imap",
        "imaps://mail.example.org",
        "INBOX",
        "712:27",
        Some(r#"{"username":"sample","password":"mail-fixture"}"#),
    )
    .await;
}

#[cfg(target_os = "linux")]
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn smb_requires_file_evidence_and_revokes_reader_proofs(pool: sqlx::PgPool) {
    exercise(
        pool,
        "smb",
        "smb://finance",
        "finance",
        "917",
        Some("fixture-binding-key-for-knowledge-share"),
    )
    .await;
}
