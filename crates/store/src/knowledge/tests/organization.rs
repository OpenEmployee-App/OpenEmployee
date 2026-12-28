use super::*;
use graph::*;

mod ambiguity;
mod review;

async fn publish(store: &Store, owner: &Human, collection: Uuid, name: &str) -> Uuid {
    store
        .publish_knowledge(
            owner,
            collection,
            0,
            doc(name, "first", "Signed operating record."),
        )
        .await
        .unwrap();
    let mut q = query(name);
    q.collection_id = Some(collection);
    store.search_knowledge(owner, q).await.unwrap()[0].citation_id
}

fn entity(citation_id: Uuid, external_key: &str) -> EntityInput {
    EntityInput {
        id: Uuid::new_v4(),
        external_key: external_key.into(),
        kind: EntityKind::Project,
        name: "Atlas".into(),
        expected_revision: 0,
        verified: true,
        citation_id,
        aliases: vec![
            Alias {
                kind: AliasKind::Translation,
                name: "地図帳".into(),
                language: Some("ja".into()),
            },
            Alias {
                kind: AliasKind::Historical,
                name: "Blue Ribbon".into(),
                language: None,
            },
            Alias {
                kind: AliasKind::Abbreviation,
                name: "ATLS".into(),
                language: None,
            },
        ],
    }
}

fn resolve(query: &str) -> Resolve {
    Resolve {
        query: query.into(),
        collection_id: None,
        kind: None,
        before: None,
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn questions_find_only_the_cited_definition_of_an_authorized_term(pool: sqlx::PgPool) {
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
    let terms = create("Finance glossary").await;
    let other = create("Partners").await;
    let mut term = entity(publish(&store, &owner, terms, "cutoff").await, "TERM-55");
    term.kind = EntityKind::Term;
    term.name = "Closing window".into();
    term.aliases[0].name = "決算期".into();
    term.aliases.push(Alias {
        kind: AliasKind::Translation,
        name: "plazo de cierre".into(),
        language: Some("es".into()),
    });
    term.verified = false;
    let ask = async |text: &str, scope| {
        let mut q = query(text);
        q.collection_id = scope;
        store
            .search_knowledge(&owner, q)
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.citation_id)
            .collect::<Vec<_>>()
    };
    let question = "¿Cuándo vence el PLAZO  de cierre?";
    store
        .save_entity(&owner, terms, term.clone())
        .await
        .unwrap();
    assert!(ask(question, None).await.is_empty());
    term.verified = true;
    term.expected_revision = 1;
    store
        .save_entity(&owner, terms, term.clone())
        .await
        .unwrap();
    let vendor = entity(publish(&store, &owner, other, "contacts").await, "VEN-9");
    store
        .save_entity(&owner, other, vendor.clone())
        .await
        .unwrap();
    let link = RelationInput {
        id: Uuid::new_v4(),
        expected_revision: 0,
        from: term.id,
        from_revision: 2,
        to: vendor.id,
        to_revision: 1,
        kind: "sponsor".into(),
        verified: true,
        citation_id: publish(&store, &owner, other, "sponsorship").await,
    };
    store.save_relation(&owner, other, link).await.unwrap();
    let direct = vec![term.citation_id];
    assert_eq!(ask(question, None).await, direct);
    assert_eq!(ask("Explain ATLS, please.", Some(terms)).await, direct);
    assert_eq!(ask("Define 「決算期」", None).await, direct);
    assert!(ask("Explain ATLS-OPS.", None).await.is_empty());
    assert!(ask("Explain plazo de cierreX", None).await.is_empty());
    assert!(ask(question, Some(other)).await.is_empty());
    assert_eq!(ask("plazo de cierre", None).await.len(), 3);
    let scoped = async |scopes| {
        let mut tx = pool.begin().await.unwrap();
        let result = search::scoped(&mut tx, worker, query(question), Some(scopes))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        result
            .into_iter()
            .map(|h| h.citation_id)
            .collect::<Vec<_>>()
    };
    assert!(scoped(vec![terms]).await.is_empty());
    store
        .set_collection_grant(&owner, terms, 1, worker, Some(read(worker)))
        .await
        .unwrap();
    assert_eq!(scoped(vec![terms]).await, direct);
    assert!(scoped(vec![other]).await.is_empty());
    store
        .set_collection_grant(&owner, terms, 2, worker, None)
        .await
        .unwrap();
    assert!(scoped(vec![terms]).await.is_empty());
    store
        .retire_claim(&owner, terms, Claim::Entity, term.id, 2)
        .await
        .unwrap();
    assert!(ask(question, None).await.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn owner_can_reconnect_a_republished_customer_without_resurrecting_a_merger(
    pool: sqlx::PgPool,
) {
    let (store, admin, owner, c) = setup(pool).await;
    let mut publisher = read(admin.id);
    publisher.can_publish = true;
    store
        .set_collection_grant(&owner, c, 1, admin.id, Some(publisher))
        .await
        .unwrap();
    let mut previous = entity(publish(&store, &owner, c, "register-a").await, "C-781");
    previous.kind = EntityKind::Customer;
    previous.name = "Harbor".into();
    previous.aliases.truncate(1);
    let mut successor = entity(publish(&store, &owner, c, "register-b").await, "C-971");
    successor.kind = EntityKind::Customer;
    successor.name = "Harbor".into();
    successor.aliases.clear();
    store
        .save_entity(&owner, c, previous.clone())
        .await
        .unwrap();
    store
        .save_entity(&owner, c, successor.clone())
        .await
        .unwrap();
    let mut edge = RelationInput {
        id: Uuid::new_v4(),
        expected_revision: 0,
        from: previous.id,
        from_revision: 1,
        to: successor.id,
        to_revision: 1,
        kind: "merged into".into(),
        verified: true,
        citation_id: publish(&store, &owner, c, "merger-minutes").await,
    };
    store.save_relation(&owner, c, edge.clone()).await.unwrap();
    let related = async || {
        store
            .organization_neighbors(&admin, successor.id, None)
            .await
            .unwrap()["relations"]
            .clone()
    };
    assert_eq!(related().await[0]["other"]["id"], json!(previous.id));
    let lookup = |kind, key: &str, citation_id| EntityReplacement {
        external_key: key.to_owned(),
        kind,
        citation_id,
    };
    let target = |citation| lookup(EntityKind::Customer, "C-781", citation);
    assert!(matches!(
        store
            .entity_replacement(&owner, c, target(previous.citation_id))
            .await,
        Err(Error::NotFound)
    ));
    store
        .publish_knowledge(
            &owner,
            c,
            1,
            doc("register-a", "second", "Harbor Logistics, formerly Harbor."),
        )
        .await
        .unwrap();
    let current = store
        .search_knowledge(&owner, query("register-a"))
        .await
        .unwrap()[0]
        .citation_id;
    assert_eq!(related().await, json!([]));
    assert!(
        store
            .resolve_entities(&owner, resolve("C-781"))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        store.entity_replacement(&admin, c, target(current)).await,
        Err(Error::Denied)
    ));
    for wrong in [
        target(successor.citation_id),
        lookup(EntityKind::Vendor, "C-781", current),
        lookup(EntityKind::Customer, "c-781", current),
        lookup(EntityKind::Customer, "Harbor", current),
    ] {
        assert!(matches!(
            store.entity_replacement(&owner, c, wrong).await,
            Err(Error::NotFound)
        ));
    }
    let repair = store
        .entity_replacement(&owner, c, target(current))
        .await
        .unwrap();
    assert_eq!(json!(repair), json!({"id":previous.id,"revision":1}));
    let changed = EntityInput {
        name: "Harbor Logistics".into(),
        aliases: vec![Alias {
            name: "Harbor".into(),
            kind: AliasKind::Historical,
            language: None,
        }],
        citation_id: current,
        expected_revision: repair.revision,
        ..previous.clone()
    };
    assert_eq!(
        store.save_entity(&owner, c, changed.clone()).await.unwrap(),
        2
    );
    assert!(matches!(
        store.save_entity(&owner, c, changed.clone()).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store.entity_replacement(&owner, c, target(current)).await,
        Err(Error::NotFound)
    ));
    assert!(
        store
            .resolve_entities(&admin, resolve("地図帳"))
            .await
            .unwrap()
            .is_empty()
    );
    let names = store
        .resolve_entities(&admin, resolve("Harbor"))
        .await
        .unwrap();
    assert_eq!(names.len(), 2);
    assert!(names.iter().all(|e| e.ambiguous));
    let old = names.iter().find(|e| e.id == previous.id).unwrap();
    assert_eq!(old.citation_id, current);
    assert!(
        matches!(&old.matched_by,Some(MatchReason::Alias{alias}) if alias.kind==AliasKind::Historical)
    );
    assert_eq!(related().await, json!([]));
    edge.expected_revision = 1;
    assert!(matches!(
        store.save_relation(&owner, c, edge.clone()).await,
        Err(Error::Denied)
    ));
    edge.from_revision = 2;
    store.save_relation(&owner, c, edge.clone()).await.unwrap();
    assert_eq!(related().await[0]["other"]["name"], "Harbor Logistics");
    store
        .retire_claim(&owner, c, Claim::Relation, edge.id, 2)
        .await
        .unwrap();
    assert_eq!(related().await, json!([]));
    assert_eq!(
        store
            .resolve_entities(&admin, resolve("Harbor"))
            .await
            .unwrap()
            .len(),
        2
    );
    store
        .retire_claim(&owner, c, Claim::Entity, changed.id, 2)
        .await
        .unwrap();
    store
        .publish_knowledge(
            &owner,
            c,
            2,
            doc("register-a", "third", "Shipping company."),
        )
        .await
        .unwrap();
    let third = store
        .search_knowledge(&owner, query("register-a"))
        .await
        .unwrap()[0]
        .citation_id;
    assert!(matches!(
        store.entity_replacement(&owner, c, target(third)).await,
        Err(Error::NotFound)
    ));
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn namesakes_explain_visible_matches_without_revealing_hidden_sources(pool: sqlx::PgPool) {
    let (store, admin, owner, first) = setup(pool).await;
    let employee = store.add_employee(&admin, "Source reader").await.unwrap();
    let token = store.employee_session(&admin, employee.id).await.unwrap();
    let reader = store.authenticate(&token).await.unwrap();
    let second = store
        .create_collection(&owner, Uuid::new_v4(), "Past staff")
        .await
        .unwrap();
    let mut a = entity(publish(&store, &owner, first, "roster").await, "hr-087");
    a.kind = EntityKind::Employee;
    a.name = "Sofia Ramos".into();
    a.aliases.clear();
    let mut b = entity(publish(&store, &owner, second, "history").await, "hr-302");
    b.kind = EntityKind::Employee;
    b.name = "Sofia Chen".into();
    b.aliases[0].name = "ソフィア・チェン".into();
    b.aliases.truncate(2);
    b.aliases[1].name = a.name.clone();
    b.verified = false;
    store.save_entity(&owner, first, a.clone()).await.unwrap();
    store.save_entity(&owner, second, b.clone()).await.unwrap();
    let mut relation = RelationInput {
        id: Uuid::new_v4(),
        expected_revision: 0,
        from: a.id,
        from_revision: 1,
        to: b.id,
        to_revision: 1,
        kind: "reports to".into(),
        verified: true,
        citation_id: a.citation_id,
    };
    assert!(matches!(
        store.save_relation(&owner, first, relation.clone()).await,
        Err(Error::Denied)
    ));
    relation.verified = false;
    store.save_relation(&owner, first, relation).await.unwrap();
    store
        .set_collection_grant(&owner, first, 1, reader.id, Some(read(reader.id)))
        .await
        .unwrap();
    let lookup = async || {
        json!(
            store
                .resolve_entities(&reader, resolve("sOFIa   RAMOS"))
                .await
                .unwrap()
        )
    };
    let one = lookup().await;
    assert_eq!(one[0]["matched_by"], json!({"field":"name"}));
    assert_eq!(one[0]["ambiguous"], false);
    assert!(!one.to_string().contains("hr-302"));
    assert_eq!(
        store
            .organization_neighbors(&reader, a.id, None)
            .await
            .unwrap()["relations"],
        json!([])
    );
    store
        .set_collection_grant(&owner, second, 1, reader.id, Some(read(reader.id)))
        .await
        .unwrap();
    let visible = lookup().await;
    let matches = visible.as_array().unwrap();
    assert_eq!(matches.len(), 2);
    assert!(matches.iter().all(|hit| hit["ambiguous"] == true));
    let former = matches.iter().find(|r| r["id"] == json!(b.id)).unwrap();
    assert_eq!(
        former["matched_by"],
        json!({"field":"alias","alias":b.aliases[1]})
    );
    assert_eq!(former["verified"], false);
    let linked = store
        .organization_neighbors(&reader, a.id, None)
        .await
        .unwrap();
    assert_eq!(linked["relations"][0]["verified"], false);
    assert_eq!(linked["relations"][0]["other"]["id"], json!(b.id));
    let edit = EntityInput {
        expected_revision: 1,
        verified: true,
        ..b.clone()
    };
    assert!(matches!(
        store.save_entity(&reader, second, edit).await,
        Err(Error::Denied)
    ));
    let translated = json!(
        store
            .resolve_entities(&reader, resolve("ソフィア・チェン"))
            .await
            .unwrap()
    );
    assert_eq!(
        translated[0]["matched_by"],
        json!({"field":"alias","alias":b.aliases[0]})
    );
    let exact = json!(
        store
            .resolve_entities(&reader, resolve("HR-302"))
            .await
            .unwrap()
    );
    assert_eq!(exact[0]["matched_by"], json!({"field":"identifier"}));
    let scoped = Resolve {
        collection_id: Some(second),
        ..resolve("Sofia Ramos")
    };
    assert_eq!(
        json!(store.resolve_entities(&reader, scoped).await.unwrap())[0]["ambiguous"],
        false
    );
    store
        .set_collection_grant(&owner, second, 2, reader.id, None)
        .await
        .unwrap();
    assert_eq!(lookup().await, one);
    assert_eq!(
        store
            .organization_neighbors(&reader, a.id, None)
            .await
            .unwrap()["relations"],
        json!([])
    );
    assert!(
        store
            .resolve_entities(&reader, resolve("ソフィア・チェン"))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        store.organization_neighbors(&reader, b.id, None).await,
        Err(Error::NotFound)
    ));
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn last_namesake_stays_ambiguous_without_a_phantom_next_page(pool: sqlx::PgPool) {
    let (store, _, owner, collection) = setup(pool).await;
    let citation = publish(&store, &owner, collection, "regional-clients").await;
    for i in 0..51 {
        let mut input = entity(citation, &format!("client-{i}"));
        input.kind = if i == 0 {
            EntityKind::Vendor
        } else {
            EntityKind::Customer
        };
        input.name = "Harbor".into();
        input.aliases.clear();
        store.save_entity(&owner, collection, input).await.unwrap();
    }
    let first = store
        .resolve_entities(&owner, resolve("harbor"))
        .await
        .unwrap();
    assert_eq!(first.len(), 50);
    let after = first.last().unwrap().next_before.unwrap();
    let last = store
        .resolve_entities(
            &owner,
            Resolve {
                before: Some(after),
                ..resolve("Harbor")
            },
        )
        .await
        .unwrap();
    assert_eq!(last.len(), 1);
    assert!(last[0].ambiguous && last[0].id > after);
    assert!(last[0].next_before.is_none());
    let customers = store
        .resolve_entities(
            &owner,
            Resolve {
                kind: Some(EntityKind::Customer),
                ..resolve("Harbor")
            },
        )
        .await
        .unwrap();
    assert_eq!(customers.len(), 50);
    assert!(
        customers
            .iter()
            .all(|m| m.ambiguous && m.next_before.is_none())
    );
    let vendor = store
        .resolve_entities(
            &owner,
            Resolve {
                kind: Some(EntityKind::Vendor),
                ..resolve("harbor")
            },
        )
        .await
        .unwrap();
    assert_eq!(vendor.len(), 1);
    assert!(!vendor[0].ambiguous);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn organization_resolution_requires_current_sources_and_owner_attestation(
    pool: sqlx::PgPool,
) {
    let (store, admin, owner, c) = setup(pool).await;
    let proof = publish(&store, &owner, c, "charter").await;
    let mut record = entity(proof, "project-443");
    let mut publisher = read(admin.id);
    publisher.can_publish = true;
    store
        .set_collection_grant(&owner, c, 1, admin.id, Some(publisher))
        .await
        .unwrap();
    assert!(matches!(
        store.save_entity(&admin, c, record.clone()).await,
        Err(Error::Denied)
    ));
    record.verified = false;
    assert_eq!(
        store.save_entity(&admin, c, record.clone()).await.unwrap(),
        1
    );
    record.verified = true;
    record.expected_revision = 1;
    let (a, b) = tokio::join!(
        store.save_entity(&owner, c, record.clone()),
        store.save_entity(&owner, c, record.clone())
    );
    assert!(matches!(
        (a, b),
        (Ok(2), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(2))
    ));
    record.verified = false;
    record.expected_revision = 2;
    assert!(matches!(
        store.save_entity(&admin, c, record.clone()).await,
        Err(Error::Conflict(_))
    ));
    assert!(
        store
            .retire_claim(&admin, c, Claim::Entity, record.id, 2)
            .await
            .is_err()
    );
    for name in ["atlas", "ATls", "  BLUE   ribbon ", "地図帳", "PROJECT-443"] {
        let found = store.resolve_entities(&admin, resolve(name)).await.unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].verified);
        assert_eq!(
            store.search_knowledge(&admin, query(name)).await.unwrap()[0].citation_id,
            proof
        );
    }
    // A second, distinct project must not merge with the first on a shared label.
    let other = entity(publish(&store, &owner, c, "other").await, "project-445");
    store.save_entity(&owner, c, other.clone()).await.unwrap();
    assert_eq!(
        store
            .resolve_entities(&owner, resolve("ATLS"))
            .await
            .unwrap()
            .len(),
        2
    );
    let exact = publish(&store, &owner, c, "ATLS").await;
    assert_eq!(
        store.search_knowledge(&admin, query("ATLS")).await.unwrap()[0].citation_id,
        exact
    );
    store
        .publish_knowledge(&owner, c, 1, doc("charter", "second", "Updated mandate."))
        .await
        .unwrap();
    assert!(
        store
            .resolve_entities(&owner, resolve("project-443"))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(store.save_entity(&owner, c, record.clone()).await.is_err());
    record.citation_id = store
        .search_knowledge(&owner, query("charter"))
        .await
        .unwrap()[0]
        .citation_id;
    assert_eq!(
        store.save_entity(&owner, c, record.clone()).await.unwrap(),
        3
    );
    store
        .retire_claim(&owner, c, Claim::Entity, record.id, 3)
        .await
        .unwrap();
    assert!(
        store
            .organization_neighbors(&admin, record.id, None)
            .await
            .is_err()
    );
    assert_eq!(
        store
            .resolve_entities(&admin, resolve("atlas"))
            .await
            .unwrap()
            .len(),
        1
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn organization_edges_require_both_endpoints_link_evidence_and_search_scope(
    pool: sqlx::PgPool,
) {
    let (store, admin, owner, a) = setup(pool).await;
    let b = store
        .create_collection(&owner, Uuid::new_v4(), "Directory")
        .await
        .unwrap();
    let c = store
        .create_collection(&owner, Uuid::new_v4(), "Governance")
        .await
        .unwrap();
    let x = entity(publish(&store, &owner, a, "charter").await, "inc-761");
    let mut y = entity(publish(&store, &owner, b, "directory").await, "hr-85");
    y.name = "Sofia Ramos".into();
    y.kind = EntityKind::Employee;
    y.aliases.clear();
    store.save_entity(&owner, a, x.clone()).await.unwrap();
    store.save_entity(&owner, b, y.clone()).await.unwrap();
    let mut edge = RelationInput {
        id: Uuid::new_v4(),
        expected_revision: 0,
        from: x.id,
        from_revision: 1,
        to: y.id,
        to_revision: 1,
        kind: "contact".into(),
        verified: false,
        citation_id: publish(&store, &owner, c, "minutes").await,
    };
    store.save_relation(&owner, c, edge.clone()).await.unwrap();
    for collection in [a, c, b] {
        store
            .set_collection_grant(&owner, collection, 1, admin.id, Some(read(admin.id)))
            .await
            .unwrap();
        let page = store
            .organization_neighbors(&admin, x.id, None)
            .await
            .unwrap();
        let hits = store.search_knowledge(&admin, query("ATLS")).await.unwrap();
        if collection != b {
            assert_eq!(page["relations"], json!([]));
            assert_eq!(hits.len(), 1);
        } else {
            assert_eq!(page["relations"][0]["other"]["name"], y.name);
            assert_eq!(page["relations"][0]["verified"], false);
            assert_eq!(hits.len(), 3);
            assert_eq!(hits[0].citation_id, x.citation_id);
        }
    }
    let mut tx = store.pool.begin().await.unwrap();
    for scopes in [vec![a, c], vec![a, b], vec![b, c], vec![a, b, c]] {
        let expected = if !scopes.contains(&a) {
            0
        } else if scopes.len() == 3 {
            3
        } else {
            1
        };
        assert_eq!(
            search::scoped(&mut tx, admin.id, query("ATLS"), Some(scopes))
                .await
                .unwrap()
                .len(),
            expected
        );
    }
    tx.commit().await.unwrap();
    let mut local = query("ATLS");
    local.collection_id = Some(a);
    assert_eq!(
        store.search_knowledge(&admin, local).await.unwrap().len(),
        1
    );
    store
        .set_collection_grant(&owner, c, 2, admin.id, None)
        .await
        .unwrap();
    assert_eq!(
        store
            .organization_neighbors(&admin, x.id, None)
            .await
            .unwrap()["relations"],
        json!([])
    );
    assert_eq!(
        store
            .search_knowledge(&admin, query("ATLS"))
            .await
            .unwrap()
            .len(),
        1
    );
    edge.verified = true;
    edge.expected_revision = 1;
    store.save_relation(&owner, c, edge.clone()).await.unwrap();
    assert_eq!(
        store
            .organization_neighbors(&owner, y.id, None)
            .await
            .unwrap()["relations"][0]["verified"],
        true
    );
    y.expected_revision = 1;
    y.name = "Sofia Chen".into();
    store.save_entity(&owner, b, y).await.unwrap();
    assert_eq!(
        store
            .organization_neighbors(&owner, x.id, None)
            .await
            .unwrap()["relations"],
        json!([])
    );
    edge.expected_revision = 2;
    assert!(store.save_relation(&owner, c, edge.clone()).await.is_err());
    edge.to_revision = 2;
    store.save_relation(&owner, c, edge.clone()).await.unwrap();
    store
        .retire_claim(&owner, c, Claim::Relation, edge.id, 3)
        .await
        .unwrap();
    assert_eq!(
        store
            .organization_neighbors(&owner, x.id, None)
            .await
            .unwrap()["relations"],
        json!([])
    );
}
