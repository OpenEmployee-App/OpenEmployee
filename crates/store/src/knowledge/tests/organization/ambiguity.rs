use super::*;
use std::collections::BTreeSet;

fn ids(hits: Vec<KnowledgeHit>) -> BTreeSet<Uuid> {
    hits.into_iter().map(|hit| hit.citation_id).collect()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn ambiguous_aliases_do_not_recommend_a_contact_until_the_reader_selects_a_record(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let owner = store.authenticate(&fixture.admin_token).await.unwrap();
    let worker: Uuid = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
        .bind(fixture.seats[0])
        .fetch_one(&pool)
        .await
        .unwrap();
    let create = async |name: &str| {
        store
            .create_collection(&owner, Uuid::new_v4(), name)
            .await
            .unwrap()
    };
    let a = create("Projects").await;
    let b = create("Contacts").await;
    let c = create("Decision log").await;
    let d = create("Former names").await;
    let project = entity(publish(&store, &owner, a, "charter").await, "PRJ-182");
    let mut contact = entity(publish(&store, &owner, b, "roster").await, "HR-52");
    contact.kind = EntityKind::Employee;
    contact.name = "Lucia".into();
    contact.aliases.clear();
    store.save_entity(&owner, a, project.clone()).await.unwrap();
    store.save_entity(&owner, b, contact.clone()).await.unwrap();
    let link = |citation_id| RelationInput {
        id: Uuid::new_v4(),
        expected_revision: 0,
        from: project.id,
        from_revision: 1,
        to: contact.id,
        to_revision: 1,
        kind: "contact".into(),
        verified: false,
        citation_id,
    };
    let minutes = link(publish(&store, &owner, c, "minutes").await);
    let notice = link(publish(&store, &owner, c, "notice").await);
    for edge in [&minutes, &notice] {
        store.save_relation(&owner, c, edge.clone()).await.unwrap();
    }
    let alias = &project.aliases[0].name;
    store
        .publish_knowledge(&owner, a, 0, doc("dictionary", "v1", alias))
        .await
        .unwrap();
    let ordinary = store
        .search_knowledge(&owner, query("dictionary"))
        .await
        .unwrap()[0]
        .citation_id;
    let mut rival = entity(publish(&store, &owner, d, "older-register").await, "VN-44");
    rival.kind = EntityKind::Vendor;
    rival.name = "Printworks".into();
    rival.aliases.truncate(1);
    rival.aliases[0].kind = AliasKind::Historical;
    rival.aliases[0].language = None;
    store.save_entity(&owner, d, rival.clone()).await.unwrap();
    let direct = async |term: &str| ids(store.search_knowledge(&owner, query(term)).await.unwrap());
    let scoped = async |term: &str, scopes: Vec<Uuid>| {
        let mut tx = pool.begin().await.unwrap();
        let hits = search::scoped(&mut tx, worker, query(term), Some(scopes))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        ids(hits)
    };
    let ambiguous = BTreeSet::from([project.citation_id, rival.citation_id, ordinary]);
    assert_eq!(direct(alias).await, ambiguous);
    let selected = BTreeSet::from([
        project.citation_id,
        minutes.citation_id,
        notice.citation_id,
        contact.citation_id,
    ]);
    assert_eq!(direct(&project.external_key).await, selected);
    let mut unique = selected.clone();
    unique.insert(ordinary);
    for collection in [a, b, c] {
        store
            .set_collection_grant(&owner, collection, 1, worker, Some(read(worker)))
            .await
            .unwrap();
    }
    // A namesake outside the duty scope or behind a missing grant cannot
    // affect the worker's recommendation, even when the owner sees both.
    assert_eq!(scoped(alias, vec![a, b, c, d]).await, unique);
    store
        .set_collection_grant(&owner, d, 1, worker, Some(read(worker)))
        .await
        .unwrap();
    assert_eq!(scoped(alias, vec![a, b, c, d]).await, ambiguous);
    assert_eq!(scoped(alias, vec![a, b, c]).await, unique);
    assert_eq!(
        scoped(&project.external_key, vec![a, b, c, d]).await,
        selected
    );
    store
        .retire_claim(&owner, c, Claim::Relation, minutes.id, 1)
        .await
        .unwrap();
    unique.remove(&minutes.citation_id);
    assert_eq!(scoped(alias, vec![a, b, c]).await, unique);
    for collection in [c, b, a] {
        store
            .set_collection_grant(&owner, collection, 2, worker, None)
            .await
            .unwrap();
        let expected = if collection == a {
            BTreeSet::new()
        } else {
            BTreeSet::from([project.citation_id, ordinary])
        };
        assert_eq!(scoped(alias, vec![a, b, c]).await, expected);
        store
            .set_collection_grant(&owner, collection, 3, worker, Some(read(worker)))
            .await
            .unwrap();
        assert_eq!(scoped(alias, vec![a, b, c]).await, unique);
    }
    // Two different records can cite the very same directory line.
    let twin = EntityInput {
        id: Uuid::new_v4(),
        external_key: "PRJ-921".into(),
        ..project.clone()
    };
    store.save_entity(&owner, a, twin.clone()).await.unwrap();
    assert_eq!(
        scoped(alias, vec![a, b, c]).await,
        BTreeSet::from([project.citation_id, ordinary])
    );
    store
        .retire_claim(&owner, a, Claim::Entity, twin.id, 1)
        .await
        .unwrap();
    assert_eq!(scoped(alias, vec![a, b, c]).await, unique);
    store
        .retire_claim(&owner, c, Claim::Relation, notice.id, 1)
        .await
        .unwrap();
    assert_eq!(
        scoped(alias, vec![a, b, c]).await,
        BTreeSet::from([project.citation_id, ordinary])
    );
}
