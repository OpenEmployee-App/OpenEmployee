use super::*;
use crate::precedence::{Attestation, Passage};

fn manual(id: &str, title: &str, rules: &[(&str, &str)]) -> KnowledgeDocument {
    KnowledgeDocument {
        external_id: id.into(),
        title: title.into(),
        source_revision: "v1".into(),
        authority: KnowledgeUse::Procedure,
        url: None,
        effective_from: None,
        effective_until: None,
        records: rules
            .iter()
            .map(|(section, rule)| KnowledgeRecord {
                locator: (*section).into(),
                text: (*rule).into(),
            })
            .collect(),
    }
}

async fn amend(case: &Setup) -> [Uuid; 6] {
    let store = &case.store;
    let procedures = manual(
        "LIB-49",
        "Loan returns",
        &[
            ("Counter", "The clerk must sign the slip."),
            ("Kiosk", "Scan the card before the barcode."),
            ("School", "The head teacher signs on behalf of the class."),
            ("Outreach", "Mobile staff collect items at closing."),
        ],
    );
    let circular = manual(
        "REV-62",
        "Staff bulletin",
        &[
            ("New counter", "Stamp the slip at reception."),
            ("New kiosk", "Scan the barcode before the card."),
        ],
    );
    for doc in [procedures, circular] {
        store
            .publish_knowledge(&case.admin, case.collection, 0, doc)
            .await
            .unwrap();
    }
    let shadow = case.scope().await;
    let batch = store.hybrid_index_batch(&shadow).await.unwrap();
    case.commit(&shadow, &batch).await.unwrap();
    store
        .activate_search_generation(&case.admin, case.collection, case.generation, None)
        .await
        .unwrap();
    let [counter, kiosk, school, outreach, desk, scanner] = [
        "Counter",
        "Kiosk",
        "School",
        "Outreach",
        "New counter",
        "New kiosk",
    ]
    .map(|key| batch.iter().find(|h| h.locator == key).unwrap());
    let mut generation = counter.generation;
    for (old, new) in [(counter, desk), (kiosk, scanner)] {
        generation = store
            .attest_precedence(
                &case.admin,
                case.collection,
                Attestation {
                    id: Uuid::new_v4(),
                    generation,
                    governing: Passage::from(new),
                    alternative: Passage::from(old),
                },
            )
            .await
            .unwrap();
    }
    [counter, kiosk, school, outreach, desk, scanner].map(|h| h.citation_id)
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_external_bulletin_leaves_space_for_unchanged_manual_sections(pool: sqlx::PgPool) {
    let case = Setup::new(pool).await;
    let all = amend(&case).await;
    let [counter, kiosk, school, outreach, desk, scanner] = all;
    let search = |q: &str| KnowledgeQuery {
        query: q.into(),
        collection_id: Some(case.collection),
        limit: Some(4),
    };
    let ids = |hits: &[KnowledgeHit]| hits.iter().map(|h| h.citation_id).collect::<Vec<_>>();
    let store = &case.store;
    let named = store
        .search_knowledge(&case.admin, search("lib-49"))
        .await
        .unwrap();
    assert_eq!(&ids(&named)[..2], &[counter, kiosk]);
    let ranked = store
        .search_knowledge(&case.admin, search("Loan returns"))
        .await
        .unwrap();
    assert_eq!(
        ids(&ranked).into_iter().collect::<BTreeSet<_>>(),
        BTreeSet::from([desk, scanner, school, outreach])
    );
    let context = store
        .governing_context(&case.admin, ranked.clone())
        .await
        .unwrap();
    assert_eq!(
        ids(&context).into_iter().collect::<BTreeSet<_>>(),
        BTreeSet::from(all)
    );
    let mut change = manual(
        "REV-62",
        "Approved loan returns",
        &[("Counter only", "The clerk no longer stamps the slip.")],
    );
    change.source_revision = "v2".into();
    store
        .publish_knowledge(&case.admin, case.collection, 1, change)
        .await
        .unwrap();
    assert!(store.governing_context(&case.admin, ranked).await.is_err());
    let fresh = store
        .search_knowledge(&case.admin, search("loan returns"))
        .await
        .unwrap();
    assert!(fresh.iter().all(|h| h.precedence.is_none()));
    assert!(fresh.iter().any(|h| h.citation_id == counter));
    assert!(fresh.iter().any(|h| h.citation_id == kiosk));
    assert!(
        fresh
            .iter()
            .any(|h| h.external_id == "REV-62" && h.revision == 2)
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn hybrid_preserves_original_scopes_after_two_external_amendments(pool: sqlx::PgPool) {
    let case = Setup::new(pool).await;
    let [counter, kiosk, school, outreach, desk, scanner] = amend(&case).await;
    let store = &case.store;
    let scope = store
        .hybrid_scope(&case.admin, case.collection, None, false)
        .await
        .unwrap();
    // No lexical overlap. Try the old manual alone, then both editions
    // with opposite winners for the two sections before the final rerank.
    let query = "circulation desk procedure";
    for candidates in [
        vec![counter, kiosk, school, outreach],
        vec![counter, desk, scanner, kiosk, school, outreach],
        vec![desk, counter, kiosk, scanner, school, outreach],
    ] {
        let fused = store
            .fuse_hybrid(&scope, query, &[candidates])
            .await
            .unwrap();
        let ids = fused.iter().map(|h| h.citation_id).collect::<Vec<_>>();
        assert_eq!(ids.len(), 4);
        let ordered = store
            .order_hybrid_results(&scope, &ids, query, 4)
            .await
            .unwrap();
        assert_eq!(ordered, [desk, scanner, school, outreach]);
    }
    // A topical word occurs in both halves of a pair. Unlike the literal
    // ID above, it should still leave space for the unamended sections.
    let query = "slip";
    let fused = store
        .fuse_hybrid(
            &scope,
            query,
            &[vec![counter, desk, kiosk, scanner, school, outreach]],
        )
        .await
        .unwrap();
    let ids = fused.iter().map(|h| h.citation_id).collect::<Vec<_>>();
    let current = store
        .order_hybrid_results(&scope, &ids, query, 4)
        .await
        .unwrap();
    assert_eq!(
        current.into_iter().collect::<BTreeSet<_>>(),
        BTreeSet::from([desk, scanner, school, outreach])
    );
}
