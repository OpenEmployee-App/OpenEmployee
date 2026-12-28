use super::*;
use crate::{
    BindSource, Keyring, KnowledgeDocument, KnowledgeRecord, KnowledgeUse, NewSource, SelectSource,
};
use sqlx::migrate::Migrator;
use std::{io::Write, os::unix::fs::OpenOptionsExt};

fn keyring() -> Keyring {
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    key
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable Postgres"]
async fn upgrade_160_keeps_manual_evidence_and_drive_grants_without_enabling_media(
    pool: sqlx::PgPool,
) {
    let previous = Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version <= 160)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    previous.run(&pool).await.unwrap();
    let old = Store { pool: pool.clone() };
    let token = old.bootstrap("Dock", "Owner").await.unwrap();
    let owner = old.authenticate(&token).await.unwrap();
    old.company_budget(&owner, 100).await.unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(owner.id())
        .execute(&pool)
        .await
        .unwrap();
    let key = keyring();
    let connection = old
        .register_knowledge_source(
            &owner,
            NewSource {
                provider: "google.drive".into(),
                label: "Files".into(),
                endpoint: "http://127.0.0.1:1/drive/v3".into(),
                index_credential: Some("index-only".into()),
            },
            Some(&key),
        )
        .await
        .unwrap();
    let folder = old
        .select_source(
            &owner,
            connection,
            SelectSource {
                label: "Briefings".into(),
                external_id: "Dock".into(),
                synchronized: true,
            },
        )
        .await
        .unwrap();
    old.bind_source_identity(
        &owner,
        connection,
        BindSource {
            principal_id: owner.id(),
            subject: "Supervisor".into(),
            credential: "reader-only".into(),
            expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
        },
        &key,
    )
    .await
    .unwrap();
    let doc = KnowledgeDocument {
        external_id: "Schedule".into(),
        title: "Schedule".into(),
        source_revision: "1".into(),
        authority: KnowledgeUse::Reference,
        url: None,
        effective_from: None,
        effective_until: None,
        records: vec![KnowledgeRecord {
            locator: "Note".into(),
            text: "Truck assignments".into(),
        }],
    };
    // Seed the historical checkpoint without running today's poller against
    // schema 160, which predates per-item diagnostics.
    let mut tx = pool.begin().await.unwrap();
    let scan_id: Uuid =
        sqlx::query_scalar("SELECT scan_id FROM knowledge_sync WHERE collection_id=$1 FOR UPDATE")
            .bind(folder)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    let saved = crate::knowledge::publish::upsert(&mut tx, folder, None, &doc)
        .await
        .unwrap();
    sqlx::query("UPDATE knowledge_objects SET last_scan=$1 WHERE id=$2")
        .bind(scan_id)
        .bind(saved.object_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE knowledge_sync SET state='scanning',pages=1,cursor_secret=$2
         WHERE collection_id=$1",
    )
    .bind(folder)
    .bind(
        key.seal_extension("knowledge.scan", scan_id, "next-drive-section")
            .unwrap(),
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let (access, _) = old
        .source_candidates(&owner, folder, "Schedule")
        .await
        .unwrap();
    let read = old
        .begin_source_read(&owner, &access, "Schedule", "1")
        .await
        .unwrap();
    assert!(
        old.confirm_source_read(&owner, &access, read, &doc)
            .await
            .unwrap()
    );
    let manual = old
        .create_collection(&owner, Uuid::new_v4(), "Past briefings")
        .await
        .unwrap();
    let profile = old
        .register_model(
            &owner,
            RegisterModel {
                profile: serde_json::from_value(
                    json!({"label":"Fixture","model":"aligned","data":{"scope":"all_authorized"},
            "endpoint":"http://127.0.0.1:5111/model","max_call_micros":0}),
                )
                .unwrap(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    let settings = || Update {
        expected: None,
        settings: Some(Settings {
            profile_id: profile,
            team_id: None,
            model_revision: "v1".into(),
            dimensions: 2,
        }),
    };
    let config = old
        .configure_media(&owner, manual, settings())
        .await
        .unwrap()
        .unwrap();
    let published = old.publish_knowledge(&owner, manual, 0, doc).await.unwrap();
    let citation: Uuid = sqlx::query_scalar(
        "INSERT INTO knowledge_media_segments(citation_id,config_id,source_sha256,
        projection_sha256,locator,embedding,source_truncated)
        SELECT id,$1,repeat('a',64),repeat('b',64),$3,ARRAY[1.,0.],true FROM knowledge_passages
        WHERE object_id=$2 RETURNING citation_id",
    )
    .bind(config)
    .bind(published.object_id)
    .bind(json!({"kind":"audio","start_ms":0,"end_ms":10000}))
    .fetch_one(&pool)
    .await
    .unwrap();
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let proof = store.media_provenance(&owner, citation).await.unwrap();
    assert_eq!(
        proof["coverage"],
        json!({"kind":"audio","intervals_ms":[[0,10000]],"gaps_ms":[],"truncated":true})
    );
    assert_eq!(proof["current_configuration"], true);
    assert_eq!(proof["sample_id"], json!(citation));
    assert!(store.media_options(&owner, folder).await.unwrap()["active"].is_null());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM knowledge_drive_samples")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    let original: Uuid = sqlx::query_scalar(
        "SELECT p.id FROM knowledge_passages p JOIN knowledge_objects o ON o.id=p.object_id
        WHERE o.collection_id=$1 AND o.external_id='Schedule' AND p.revision=o.revision",
    )
    .bind(folder)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        store
            .checked_citation(&owner, original)
            .await
            .unwrap()
            .hit
            .excerpt,
        "Truck assignments"
    );
    let status = store.sync_status(&owner, folder).await.unwrap();
    assert_eq!((status.indexed, status.pages), (1, 1));
    assert_eq!((status.failed_at, status.failed_object_id), (None, None));
    sqlx::query("UPDATE knowledge_sync SET due_at='epoch' WHERE collection_id=$1")
        .bind(folder)
        .execute(&pool)
        .await
        .unwrap();
    let prior = store.claim_scan().await.unwrap().unwrap();
    assert_eq!(
        prior.cursor(&key).unwrap().unwrap().as_str(),
        "next-drive-section"
    );
    let opt_in = store
        .configure_media(&owner, folder, settings())
        .await
        .unwrap()
        .unwrap();
    assert!(store.finish_scan(&prior, &key, vec![], None).await.is_err());
    let current = store.claim_scan().await.unwrap().unwrap();
    assert!(current.cursor(&key).unwrap().is_none());
    let scope = store
        .media_scope(&owner, folder, yes(opt_in), InputKind::Text, None)
        .await
        .unwrap();
    let held = store.reserve_media(&owner, scope).await.unwrap();
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(json!({"deny_model_sources":[format!("connection.{}",connection.simple())]}))
        .bind(owner.id())
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        store.start_model_call(profile, held.permit.origin).await,
        Err(Error::Denied)
    ));
}
