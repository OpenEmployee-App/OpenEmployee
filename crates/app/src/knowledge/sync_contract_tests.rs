use super::*;
use openemployee_store::{NewSource, SelectSource};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn unsupported_scan_cannot_replace_an_index_or_advance_its_checkpoint(pool: sqlx::PgPool) {
    let db = Store::from_pool(pool).await.unwrap();
    let token = db.bootstrap("Reference", "Owner").await.unwrap();
    let owner = db.authenticate(&token).await.unwrap();
    let key = notion_tests::keyring();
    let source = db
        .register_knowledge_source(
            &owner,
            NewSource {
                provider: "fireflies".into(),
                label: "Meetings".into(),
                endpoint: "http://127.0.0.1:1".into(),
                index_credential: Some("fixture-index".into()),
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
                external_id: "U".into(),
                label: "Operations".into(),
                synchronized: true,
            },
        )
        .await
        .unwrap();
    let mut doc = sync::normalize(
        openemployee_connectors::Document {
            id: "M".into(),
            collection: "U".into(),
            title: "Terms".into(),
            text: "Renewal".into(),
            revision: "r1".into(),
            access: openemployee_connectors::Access::Revalidate,
            updated_at: None,
            url: None,
        },
        "U",
    )
    .unwrap();
    let mut initial = db.claim_scan().await.unwrap().unwrap();
    let provider = initial.provider.clone();
    // Check the running platform's manifests; SMB is Linux-only.
    for adapter in openemployee_connectors::manifests() {
        initial.provider = adapter.provider.into();
        assert_eq!(
            initial.checks_departures(),
            adapter.operations.contains(&"scan"),
            "{}",
            adapter.provider
        );
    }
    initial.provider = provider;
    db.finish_scan(&initial, &key, vec![doc.clone()], None)
        .await
        .unwrap();
    let before = db.sync_status(&owner, collection).await.unwrap();
    // Simulate a snapshot restored without its scanning adapter.
    sqlx::query("UPDATE connections SET provider='fixture.future' WHERE id=$1")
        .bind(source)
        .execute(db.postgres())
        .await
        .unwrap();
    sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
        .bind(collection)
        .execute(db.postgres())
        .await
        .unwrap();
    let future = db.claim_scan().await.unwrap().unwrap();
    assert_eq!(future.provider, "fixture.future");
    assert!(db.finish_scan(&future, &key, vec![], None).await.is_err());
    doc.external_id = "other".into();
    assert!(
        db.finish_scan(&future, &key, vec![doc], Some("next"))
            .await
            .is_err()
    );
    db.fail_scan(&future, "unsupported", None).await.unwrap();
    let after = db.sync_status(&owner, collection).await.unwrap();
    assert_eq!(
        (
            after.state.as_str(),
            after.indexed,
            after.removed,
            after.pages
        ),
        ("unsupported", 1, 0, 0)
    );
    assert_eq!(after.completed_at, before.completed_at);
}
