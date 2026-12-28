use super::*;
use crate::{RegisterModel, local_access::EmployeeDeparture};

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn upgrade_distinguishes_old_grants_from_explicit_reauthorization(pool: sqlx::PgPool) {
    use sqlx::migrate::Migrator;
    let previous = Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version <= 121)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    previous.run(&pool).await.unwrap();
    let (store, admin, owner, collection) = setup(pool.clone()).await;
    let disabled = store.add_employee(&admin, "Disabled").await.unwrap().id;
    let renewed = store
        .add_employee(&admin, "Granted again")
        .await
        .unwrap()
        .id;
    let old_reader = store
        .add_employee(&admin, "Original grant")
        .await
        .unwrap()
        .id;
    sqlx::query(
        "INSERT INTO knowledge_members(collection_id,principal_id,binding)
        SELECT $1,id,gen_random_uuid() FROM principals WHERE id=ANY($2)",
    )
    .bind(collection)
    .bind([disabled, renewed, old_reader])
    .execute(&pool)
    .await
    .unwrap();
    store
        .publish_knowledge(&owner, collection, 0, doc("BA-2", "1", "Retained record"))
        .await
        .unwrap();
    let model = profile(&store, &admin).await;
    let old = sign_in(&store, &admin, old_reader).await;
    let prior = store.search_knowledge(&old, query("BA-2")).await.unwrap();
    let original = store.record_evidence(&old, model, &prior).await.unwrap();
    activate(&pool, disabled, false).await;
    for id in [owner.id(), renewed, old_reader] {
        activate(&pool, id, false).await;
        sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,'scim.employee_activation_changed',$2)")
            .bind(admin.id()).bind(json!({"id":id,"active":false})).execute(&pool).await.unwrap();
        activate(&pool, id, true).await;
    }
    sqlx::query("UPDATE knowledge_members SET binding=gen_random_uuid() WHERE principal_id=$1")
        .bind(renewed)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO history(actor_id,event,detail) VALUES($1,'knowledge.access_changed',$2)",
    )
    .bind(admin.id())
    .bind(json!({"principal":renewed,"collection":collection}))
    .execute(&pool)
    .await
    .unwrap();
    crate::MIGRATOR.run(&pool).await.unwrap();
    activate(&pool, disabled, true).await;
    for former in [disabled, owner.id(), old_reader] {
        let person = sign_in(&store, &admin, former).await;
        assert!(store.collection_grants(&person, collection).await.is_err());
        assert!(store.knowledge_evidence(&person, original).await.is_err());
        assert!(
            store
                .search_knowledge(&person, query("BA-2"))
                .await
                .unwrap()
                .is_empty()
        );
    }
    let person = sign_in(&store, &admin, renewed).await;
    assert_eq!(
        store
            .search_knowledge(&person, query("BA-2"))
            .await
            .unwrap()
            .len(),
        1
    );
}

async fn profile(store: &Store, admin: &Human) -> Uuid {
    store.company_budget(admin, 0).await.unwrap();
    store
        .register_model(
            admin,
            RegisterModel {
                profile: serde_json::from_value(
                    json!({"label":"Local fixture","endpoint":"http://127.0.0.1:1",
            "model":"reader","data":{"scope":"all_authorized"},"max_call_micros":0}),
                )
                .unwrap(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id
}

async fn sign_in(store: &Store, admin: &Human, id: Uuid) -> Human {
    let token = store.employee_session(admin, id).await.unwrap();
    store.authenticate(&token).await.unwrap()
}

async fn activate(pool: &sqlx::PgPool, id: Uuid, active: bool) {
    sqlx::query("UPDATE principals SET enabled=$2 WHERE id=$1")
        .bind(id)
        .bind(active)
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn connected_source_ownership_is_not_restored_by_local_recovery(pool: sqlx::PgPool) {
    let (store, admin, reader, _) = setup(pool.clone()).await;
    let connection = store
        .register_knowledge_source(
            &admin,
            NewSource {
                label: "Reference".into(),
                provider: "wikipedia".into(),
                endpoint: "http://127.0.0.1:1".into(),
                index_credential: None,
            },
            None,
        )
        .await
        .unwrap();
    let select = |key: &str| SelectSource {
        external_id: key.into(),
        label: "Records".into(),
        synchronized: true,
    };
    let collection = store
        .select_source(&admin, connection, select("1"))
        .await
        .unwrap();
    store
        .set_collection_grant(&admin, collection, 1, reader.id(), Some(read(reader.id())))
        .await
        .unwrap();
    let independent = store
        .source_access(&reader, connection, Some(collection))
        .await
        .unwrap();
    assert!(store.source_access(&admin, connection, None).await.is_ok());
    activate(&pool, admin.id(), false).await;
    activate(&pool, admin.id(), true).await;
    let session = store.recovery_session(admin.id()).await.unwrap();
    let recovered = store.authenticate(&session).await.unwrap();
    assert!(
        store
            .knowledge_sources(&recovered)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .select_source(&recovered, connection, select("2"))
            .await
            .is_err()
    );
    assert!(
        store
            .source_access(&recovered, connection, None)
            .await
            .is_err()
    );
    assert!(store.sync_status(&recovered, collection).await.is_err());
    store
        .check_source_access(&reader, &independent)
        .await
        .unwrap();
    assert!(!store.knowledge_sources(&reader).await.unwrap()[0].owned);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_same_name_hire_cannot_reuse_a_closed_employees_manifest(pool: sqlx::PgPool) {
    let (store, admin, owner, collection) = setup(pool.clone()).await;
    let model = profile(&store, &admin).await;
    let original = store.add_employee(&admin, "River").await.unwrap().id;
    let reader = sign_in(&store, &admin, original).await;
    store
        .set_collection_grant(&owner, collection, 1, original, Some(read(original)))
        .await
        .unwrap();
    store
        .publish_knowledge(&owner, collection, 0, doc("B-47", "1", "Collection scope"))
        .await
        .unwrap();
    let old = store
        .search_knowledge(&reader, query("B-47"))
        .await
        .unwrap();
    let evidence = store.record_evidence(&reader, model, &old).await.unwrap();
    let expected_revision =
        sqlx::query_scalar("SELECT revision FROM local_employee_accounts WHERE principal_id=$1")
            .bind(original)
            .fetch_one(&pool)
            .await
            .unwrap();
    store
        .close_local_employee(
            &admin,
            original,
            EmployeeDeparture {
                expected_revision,
                confirm_name: "River".into(),
            },
        )
        .await
        .unwrap();
    assert!(store.knowledge_evidence(&reader, evidence).await.is_err());
    let replacement = store.add_employee(&admin, "River").await.unwrap().id;
    assert_ne!(original, replacement);
    let hired = sign_in(&store, &admin, replacement).await;
    assert!(
        store
            .search_knowledge(&hired, query("B-47"))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .knowledge_history(&hired, None)
            .await
            .unwrap()
            .iter()
            .all(|r| r.hits == 0)
    );
    let generation = store.collections(&owner).await.unwrap()[0].generation;
    store
        .set_collection_grant(
            &owner,
            collection,
            generation,
            replacement,
            Some(read(replacement)),
        )
        .await
        .unwrap();
    assert!(store.knowledge_evidence(&hired, evidence).await.is_err());
    assert!(store.record_evidence(&hired, model, &old).await.is_err());
    let fresh = store.search_knowledge(&hired, query("B-47")).await.unwrap();
    assert_eq!(fresh[0].citation_id, old[0].citation_id);
    assert!(store.record_evidence(&hired, model, &fresh).await.is_ok());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn former_owner_has_no_grant_authority_but_independent_publications_survive(
    pool: sqlx::PgPool,
) {
    let (store, admin, owner, collection) = setup(pool.clone()).await;
    let editor = store
        .add_employee(&admin, "Continuing editor")
        .await
        .unwrap()
        .id;
    let other = store
        .add_employee(&admin, "Another reader")
        .await
        .unwrap()
        .id;
    let mut grant = read(editor);
    grant.can_publish = true;
    store
        .set_collection_grant(&owner, collection, 1, editor, Some(grant))
        .await
        .unwrap();
    let retained = sign_in(&store, &admin, editor).await;
    store
        .publish_knowledge(
            &owner,
            collection,
            0,
            doc("A-49", "1", "Independent company record"),
        )
        .await
        .unwrap();
    activate(&pool, owner.id(), false).await;
    activate(&pool, owner.id(), true).await;
    let returning = sign_in(&store, &admin, owner.id()).await;
    assert!(
        store
            .collection_grants(&returning, collection)
            .await
            .is_err()
    );
    assert!(
        !store
            .collections(&returning)
            .await
            .unwrap()
            .iter()
            .any(|c| c.id == collection)
    );
    let (generation, recorded): (i64, Uuid) =
        sqlx::query_as("SELECT generation,owner_id FROM knowledge_collections WHERE id=$1")
            .bind(collection)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(recorded, owner.id());
    for actor in [&returning, &admin, &retained] {
        for target in [actor.id(), other] {
            assert!(matches!(
                store
                    .set_collection_grant(actor, collection, generation, target, Some(read(target)))
                    .await,
                Err(Error::Denied)
            ));
        }
    }
    assert!(
        store
            .create_collection(&returning, collection, "Private procedures")
            .await
            .is_err()
    );
    assert!(
        store
            .create_publisher(
                &returning,
                collection,
                "Expired",
                Utc::now() + Duration::hours(1)
            )
            .await
            .is_err()
    );
    assert!(
        store
            .publish_knowledge(&returning, collection, 1, doc("A-49", "2", "Former editor"))
            .await
            .is_err()
    );
    assert_eq!(
        store
            .search_knowledge(&retained, query("A-49"))
            .await
            .unwrap()
            .len(),
        1
    );
    store
        .publish_knowledge(
            &retained,
            collection,
            1,
            doc("A-49", "2", "Current company record"),
        )
        .await
        .unwrap();
    assert_eq!(
        store
            .search_knowledge(&retained, query("A-49"))
            .await
            .unwrap()[0]
            .excerpt,
        "Current company record"
    );
    assert!(
        store
            .search_knowledge(&admin, query("A-49"))
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn new_session_after_reactivation_needs_new_authority_and_new_evidence(pool: sqlx::PgPool) {
    let (store, admin, worker, _) = setup(pool.clone()).await;
    let model = profile(&store, &admin).await;
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Dispatch")
        .await
        .unwrap();
    store
        .set_collection_grant(&admin, collection, 1, worker.id(), Some(read(worker.id())))
        .await
        .unwrap();
    store
        .publish_knowledge(
            &admin,
            collection,
            0,
            doc("TR-67", "r1", "Private depot hours"),
        )
        .await
        .unwrap();
    let mut config = store.history_policy(&admin).await.unwrap();
    config.capture_collections = vec![collection];
    config.operator_content = true;
    store.set_history_policy(&admin, config).await.unwrap();
    let search = || KnowledgeQuery {
        collection_id: Some(collection),
        ..query("depot hours")
    };
    let prior = store.search_and_save(&worker, search()).await.unwrap();
    let original = store.record_evidence(&worker, model, &prior).await.unwrap();
    let reserved = store
        .reserve_knowledge(&worker, model, None, Uuid::new_v4(), &[original])
        .await
        .unwrap();
    assert_eq!(
        store.knowledge_history(&worker, None).await.unwrap()[0]
            .query
            .as_deref(),
        Some("depot hours")
    );
    let kept = store.search_knowledge(&admin, search()).await.unwrap();
    let independent = store.record_evidence(&admin, model, &kept).await.unwrap();
    activate(&pool, worker.id(), false).await;
    activate(&pool, worker.id(), true).await;
    let store = Store::from_pool(pool).await.unwrap();
    let returning = sign_in(&store, &admin, worker.id()).await;
    assert!(store.knowledge_evidence(&worker, original).await.is_err());
    assert!(
        store
            .start_model_call(model, reserved.origin)
            .await
            .is_err()
    );
    assert!(
        store
            .knowledge_evidence(&returning, original)
            .await
            .is_err()
    );
    assert!(
        store
            .search_knowledge(&returning, search())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .knowledge_history(&returning, None)
            .await
            .unwrap()
            .iter()
            .all(|row| row.query.is_none())
    );
    assert_eq!(
        store.knowledge_evidence(&admin, independent).await.unwrap(),
        kept
    );
    let generation = store
        .collections(&admin)
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.id == collection)
        .unwrap()
        .generation;
    store
        .set_collection_grant(
            &admin,
            collection,
            generation,
            worker.id(),
            Some(read(worker.id())),
        )
        .await
        .unwrap();
    let new = store.search_knowledge(&returning, search()).await.unwrap();
    assert_eq!(new[0].citation_id, prior[0].citation_id);
    assert_ne!(new[0].binding, prior[0].binding);
    assert!(
        store
            .knowledge_evidence(&returning, original)
            .await
            .is_err()
    );
    assert!(
        store
            .reserve_knowledge(&returning, model, None, Uuid::new_v4(), &[original])
            .await
            .is_err()
    );
    assert!(
        store
            .knowledge_history(&returning, None)
            .await
            .unwrap()
            .iter()
            .all(|row| row.query.is_none())
    );
    let fresh = store
        .record_evidence(&returning, model, &new)
        .await
        .unwrap();
    assert_eq!(
        store.knowledge_evidence(&returning, fresh).await.unwrap(),
        new
    );
}
