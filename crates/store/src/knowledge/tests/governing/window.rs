use super::*;

fn top(text: &str, limit: u32) -> KnowledgeQuery {
    KnowledgeQuery {
        limit: Some(limit),
        ..query(text)
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_labelled_draft_does_not_take_the_only_slot_for_a_matching_section(pool: sqlx::PgPool) {
    let (store, reader, owner, collection) = setup(pool).await;
    for (id, text) in [
        ("CO-7", "Transporte nocturno: embarque por el lado este."),
        (
            "CO-9",
            "Estado: borrador\nTransporte nocturno: transporte nocturno por el lado oeste.",
        ),
    ] {
        let mut item = doc(id, "v1", text);
        item.title = "Terminal del río".into();
        store
            .publish_knowledge(&owner, collection, 0, item)
            .await
            .unwrap();
    }
    let generation = store
        .set_collection_grant(&owner, collection, 1, reader.id(), Some(read(reader.id())))
        .await
        .unwrap();
    let lookup = async |q: &str, limit| {
        store
            .search_knowledge(&reader, top(q, limit))
            .await
            .unwrap()
    };
    let pair = lookup("Transporte nocturno", 2).await;
    assert_eq!(
        pair.iter()
            .map(|h| h.external_id.as_str())
            .collect::<Vec<_>>(),
        ["CO-7", "CO-9"]
    );
    assert!(pair.iter().all(|r| r.precedence.is_none()));
    assert_eq!(lookup("Transporte nocturno", 1).await, pair[..1]);
    assert_eq!(lookup("Transporte nocturno borrador", 1).await[0], pair[1]);
    assert_eq!(lookup("CO-9", 1).await[0], pair[1]);
    store
        .set_collection_grant(&owner, collection, generation, reader.id(), None)
        .await
        .unwrap();
    assert!(lookup("Transporte nocturno", 1).await.is_empty());
    assert!(store.governing_context(&reader, pair).await.is_err());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn consolidating_notices_cannot_hide_the_independent_evening_route(pool: sqlx::PgPool) {
    let (store, reader, owner, collection) = setup(pool.clone()).await;
    let mut generation = store
        .set_collection_grant(&owner, collection, 1, reader.id(), Some(read(reader.id())))
        .await
        .unwrap();
    let stops = ["Atrium", "Balcony", "Gallery", "Workshop"];
    let mut current = doc("BUS-910", "2", "Unused");
    current.title = "City shuttle map".into();
    current.effective_until = Some(Utc::now() + Duration::days(7));
    current.records = stops
        .iter()
        .map(|stop| KnowledgeRecord {
            locator: stop.to_string(),
            text: format!("Board at the {stop} after the bell."),
        })
        .collect();
    let publication = store
        .publish_knowledge(&owner, collection, 0, current)
        .await
        .unwrap();
    let mut choices = Vec::new();
    for (i, stop) in stops.iter().enumerate() {
        let next = store
            .search_knowledge(&owner, top(stop, 1))
            .await
            .unwrap()
            .remove(0);
        let mut notice = doc(
            &format!("CARD-{i}"),
            "1",
            "Check in at the former entrance.",
        );
        notice.title = "Shuttle boarding".into();
        store
            .publish_knowledge(&owner, collection, 0, notice)
            .await
            .unwrap();
        let prior = store
            .search_knowledge(&owner, top(&format!("CARD-{i}"), 1))
            .await
            .unwrap()
            .remove(0);
        generation = store
            .attest_precedence(&owner, collection, pair(&next, &prior, generation))
            .await
            .unwrap();
        choices.push((next.citation_id, prior.citation_id));
    }
    let evening = put(
        &store,
        &owner,
        collection,
        "LATE-9",
        "Shuttle boarding after dark requires a reservation.",
    )
    .await;
    let hits = store
        .search_knowledge(&reader, top("Shuttle boarding", 3))
        .await
        .unwrap();
    assert_eq!(hits.len(), 3);
    assert_eq!(hits[2].citation_id, evening.citation_id);
    assert!(hits[2].precedence.is_none());
    let context = store
        .governing_context(&reader, hits.clone())
        .await
        .unwrap();
    assert_eq!(context.len(), 5);
    for pair in context[..4].chunks_exact(2) {
        assert!(choices.contains(&(pair[0].citation_id, pair[1].citation_id)));
    }
    let full = store
        .search_knowledge(&reader, query("Shuttle boarding"))
        .await
        .unwrap();
    assert_eq!(&full[..3], hits);
    assert_eq!(full.len(), 5);
    for alt in &full[3..] {
        assert!(
            hits.iter()
                .any(|h| h.citation_id == alt.precedence.as_ref().unwrap().peer)
        );
    }
    // Cross the manual's expiry boundary without a new publication. Both
    // the validity of the rule and that of the paired markers end together.
    sqlx::query(
        "WITH expired AS (
        UPDATE knowledge_revisions SET effective_until=statement_timestamp()
        WHERE object_id=$1 RETURNING object_id
    ) UPDATE knowledge_precedence SET valid_until=statement_timestamp()
        WHERE governing IN (SELECT id FROM knowledge_passages JOIN expired USING(object_id))",
    )
    .bind(publication.object_id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(store.governing_context(&reader, hits).await.is_err());
    let fresh = store
        .search_knowledge(&reader, query("Shuttle boarding"))
        .await
        .unwrap();
    assert_eq!(fresh.len(), 5);
    assert!(
        fresh
            .iter()
            .all(|h| h.precedence.is_none() && h.object_id != publication.object_id)
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_detached_addendum_cannot_replace_a_different_section_in_literal_lookup(
    pool: sqlx::PgPool,
) {
    let (store, _, owner, collection) = setup(pool).await;
    let mut policy = doc("AC-860", "4", "Volunteers collect badges from reception.");
    policy.title = "Gallery access".into();
    policy.records[0].locator = "Volunteers".into();
    policy.records.extend([
        KnowledgeRecord {
            locator: "Loan couriers".into(),
            text: "Use the loading entrance and bring the customs papers.".into(),
        },
        KnowledgeRecord {
            locator: "Volunteer amendment".into(),
            text: "The conservator now hands out badges.".into(),
        },
    ]);
    store
        .publish_knowledge(&owner, collection, 0, policy)
        .await
        .unwrap();
    let sections = store
        .search_knowledge(&owner, top("AC-860", 2))
        .await
        .unwrap();
    let [prior, courier] = sections.as_slice() else {
        panic!("missing named sections")
    };
    assert_eq!(courier.locator, "Loan couriers");
    let amendment = store
        .search_knowledge(&owner, top("conservator", 1))
        .await
        .unwrap()
        .remove(0);
    store
        .attest_precedence(&owner, collection, pair(&amendment, prior, 1))
        .await
        .unwrap();
    let ids = |hits: &[KnowledgeHit]| hits.iter().map(|h| h.citation_id).collect::<Vec<_>>();
    for limit in [2, 8] {
        let exact = store
            .search_knowledge(&owner, top(" ac-860 ", limit))
            .await
            .unwrap();
        assert_eq!(ids(&exact), [prior.citation_id, courier.citation_id]);
        assert_eq!(
            exact[0].precedence.as_ref().unwrap().peer,
            amendment.citation_id
        );
        let evidence = store.governing_context(&owner, exact).await.unwrap();
        assert_eq!(
            ids(&evidence),
            [
                amendment.citation_id,
                prior.citation_id,
                courier.citation_id
            ]
        );
    }
    let current = store
        .search_knowledge(&owner, top("reception", 1))
        .await
        .unwrap();
    assert_eq!(ids(&current), [amendment.citation_id]);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_prior_unresolved_selection_cannot_outlive_a_new_owner_decision(pool: sqlx::PgPool) {
    let (store, _, owner, collection) = setup(pool).await;
    let old = put(
        &store,
        &owner,
        collection,
        "ML-331",
        "Reed samples dry for six hours.",
    )
    .await;
    let new = put(
        &store,
        &owner,
        collection,
        "ML-442",
        "Reed samples dry for four hours.",
    )
    .await;
    let disputed = store
        .search_knowledge(&owner, query("reed samples"))
        .await
        .unwrap();
    assert_eq!(disputed.len(), 2);
    assert!(disputed.iter().all(|h| h.precedence.is_none()));
    assert_eq!(
        store
            .governing_context(&owner, disputed.clone())
            .await
            .unwrap(),
        disputed
    );
    store
        .attest_precedence(&owner, collection, pair(&new, &old, 1))
        .await
        .unwrap();
    assert!(matches!(
        store.governing_context(&owner, disputed).await,
        Err(Error::Conflict(_))
    ));
    let fresh = store
        .search_knowledge(&owner, top("six hours", 1))
        .await
        .unwrap();
    let evidence = store.governing_context(&owner, fresh).await.unwrap();
    assert_eq!(evidence[0].citation_id, new.citation_id);
    assert_eq!(evidence[1].citation_id, old.citation_id);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expiring_one_overlapping_policy_invalidates_the_whole_earlier_comparison(
    pool: sqlx::PgPool,
) {
    let (store, _, owner, collection) = setup(pool.clone()).await;
    let permanent = put(&store, &owner, collection, "TT-10", "Return linen by noon.").await;
    let mut event = doc("TT-11", "2", "Return linen by sunset during the fair.");
    event.effective_from = Some(Utc::now() - Duration::days(4));
    event.effective_until = Some(Utc::now() + Duration::days(2));
    let limited = store
        .publish_knowledge(&owner, collection, 0, event)
        .await
        .unwrap();
    let both = store
        .search_knowledge(&owner, query("return linen"))
        .await
        .unwrap();
    assert_eq!(both.len(), 2);
    assert!(both.iter().all(|h| h.precedence.is_none()));
    // Simulate crossing a date boundary without a new publication or ACL epoch.
    sqlx::query(
        "UPDATE knowledge_revisions SET effective_until=clock_timestamp() WHERE object_id=$1",
    )
    .bind(limited.object_id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        store.governing_context(&owner, both).await,
        Err(Error::Conflict(_))
    ));
    let fresh = store
        .search_knowledge(&owner, query("return linen"))
        .await
        .unwrap();
    assert_eq!(fresh, [permanent]);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn one_manual_keeps_an_independent_rule_beside_an_in_place_amendment(pool: sqlx::PgPool) {
    let (store, reader, owner, collection) = setup(pool).await;
    let mut manual = doc(
        "DEP-507",
        "7",
        "Reusable crates go back within fourteen days.",
    );
    manual.title = "Crate returns".into();
    manual.records[0].locator = "Depot terms".into();
    manual.records.extend([
        KnowledgeRecord {
            locator: "Depot addendum".into(),
            text: "Reusable crates go back within seven days.".into(),
        },
        KnowledgeRecord {
            locator: "Mobile stalls".into(),
            text: "Vendors must bring the empties back by sundown.".into(),
        },
    ]);
    store
        .publish_knowledge(&owner, collection, 0, manual)
        .await
        .unwrap();
    let generation = store
        .set_collection_grant(&owner, collection, 1, reader.id(), Some(read(reader.id())))
        .await
        .unwrap();
    let before = store
        .search_knowledge(&reader, top("Crate returns", 2))
        .await
        .unwrap();
    let [prior, current] = before.as_slice() else {
        panic!("expected both depot terms")
    };
    assert!(before.iter().all(|h| h.precedence.is_none()));
    assert_eq!(
        (prior.locator.as_str(), current.locator.as_str()),
        ("Depot terms", "Depot addendum")
    );
    let stall = store
        .search_knowledge(&reader, top("sundown", 1))
        .await
        .unwrap()
        .remove(0);
    let decision = pair(current, prior, generation);
    let version = store
        .attest_precedence(&owner, collection, decision.clone())
        .await
        .unwrap();
    let ids = |hits: &[KnowledgeHit]| hits.iter().map(|h| h.citation_id).collect::<Vec<_>>();
    let short = store
        .search_knowledge(&reader, top("Crate returns", 2))
        .await
        .unwrap();
    assert_eq!(ids(&short), [current.citation_id, stall.citation_id]);
    assert!(short[1].precedence.is_none());
    let full = store
        .search_knowledge(&reader, query("Crate returns"))
        .await
        .unwrap();
    assert_eq!(ids(&full), ids(&short));
    let evidence = store.governing_context(&reader, short).await.unwrap();
    assert_eq!(
        ids(&evidence),
        [current.citation_id, prior.citation_id, stall.citation_id]
    );
    let exact = store
        .search_knowledge(&reader, top(" dep-507 ", 2))
        .await
        .unwrap();
    assert_eq!(ids(&exact), ids(&before));
    let version = store
        .withdraw_precedence(&owner, collection, decision.id, version)
        .await
        .unwrap();
    let unresolved = store
        .search_knowledge(&reader, top("Crate returns", 2))
        .await
        .unwrap();
    assert_eq!(ids(&unresolved), ids(&before));
    assert!(unresolved.iter().all(|h| h.precedence.is_none()));
    assert!(store.governing_context(&reader, evidence).await.is_err());
    store
        .set_collection_grant(&owner, collection, version, reader.id(), None)
        .await
        .unwrap();
    assert!(
        store
            .search_knowledge(&reader, query("Crate returns"))
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_amendment_does_not_displace_the_other_section_of_a_literal_id(pool: sqlx::PgPool) {
    let (store, reader, owner, collection) = setup(pool).await;
    store
        .set_collection_grant(&owner, collection, 1, reader.id(), Some(read(reader.id())))
        .await
        .unwrap();
    let mut guide = doc(
        "MAR-410",
        "1",
        "East basin: inspect the service cage every third day.",
    );
    guide.title = "Harbor equipment".into();
    guide.records[0].locator = "East basin".into();
    guide.records.push(KnowledgeRecord {
        locator: "West basin".into(),
        text: "West basin: test the hoist weekly.".into(),
    });
    store
        .publish_knowledge(&owner, collection, 0, guide)
        .await
        .unwrap();
    let initial = store
        .search_knowledge(&reader, top("MAR-410", 2))
        .await
        .unwrap();
    let [east, west] = initial.as_slice() else {
        panic!("missing original section")
    };
    assert_eq!(east.locator, "East basin");
    assert_eq!(west.locator, "West basin");
    let notice = put(
        &store,
        &owner,
        collection,
        "MAR-412",
        "East basin: inspect the service cage daily.",
    )
    .await;
    let generation = store
        .attest_precedence(&owner, collection, pair(&notice, east, 2))
        .await
        .unwrap();
    let exact = store
        .search_knowledge(&reader, top(" mar-410 ", 2))
        .await
        .unwrap();
    assert_eq!(
        exact.iter().map(|h| h.citation_id).collect::<Vec<_>>(),
        vec![east.citation_id, west.citation_id]
    );
    assert_eq!(
        exact[0].precedence.as_ref().unwrap().peer,
        notice.citation_id
    );
    assert!(exact[1].precedence.is_none());
    let expanded = store.governing_context(&reader, exact).await.unwrap();
    assert_eq!(
        expanded.iter().map(|h| h.citation_id).collect::<Vec<_>>(),
        vec![notice.citation_id, east.citation_id, west.citation_id]
    );
    assert_eq!(
        store
            .search_knowledge(&reader, top("hoist", 1))
            .await
            .unwrap()[0]
            .citation_id,
        west.citation_id
    );
    store
        .set_collection_grant(&owner, collection, generation, reader.id(), None)
        .await
        .unwrap();
    assert!(
        store
            .search_knowledge(&reader, top("MAR-410", 2))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(store.governing_context(&reader, expanded).await.is_err());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn two_matching_halves_of_one_decision_do_not_hide_a_second_rule(pool: sqlx::PgPool) {
    let (store, _, owner, collection) = setup(pool).await;
    let mut local = Vec::new();
    for (key, body) in [
        ("SEA-17", "South pier: check a gate every shift."),
        ("SEA-19", "South pier: check a gate twice a shift."),
    ] {
        let mut rule = doc(key, "1", body);
        rule.title = "Gate inspection".into();
        store
            .publish_knowledge(&owner, collection, 0, rule)
            .await
            .unwrap();
        local.push(
            store
                .search_knowledge(&owner, top(key, 1))
                .await
                .unwrap()
                .remove(0),
        );
    }
    let north = put(
        &store,
        &owner,
        collection,
        "SEA-20",
        "Gate inspection at the north pier follows the tide change.",
    )
    .await;
    store
        .attest_precedence(&owner, collection, pair(&local[1], &local[0], 1))
        .await
        .unwrap();
    let first = store
        .search_knowledge(&owner, top("Gate inspection", 1))
        .await
        .unwrap();
    assert_eq!(first[0].citation_id, local[1].citation_id);
    let short = store
        .search_knowledge(&owner, top("Gate inspection", 2))
        .await
        .unwrap();
    assert_eq!(
        short
            .iter()
            .map(|h| h.external_id.as_str())
            .collect::<Vec<_>>(),
        vec!["SEA-19", "SEA-20"]
    );
    assert_eq!(short[1].citation_id, north.citation_id);
    assert!(short[1].precedence.is_none());
    let context = store.governing_context(&owner, short).await.unwrap();
    assert_eq!(
        context
            .iter()
            .map(|h| h.external_id.as_str())
            .collect::<Vec<_>>(),
        vec!["SEA-19", "SEA-17", "SEA-20"]
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn current_dates_and_unlinked_proposals_never_manufacture_precedence(pool: sqlx::PgPool) {
    let (store, reader, owner, collection) = setup(pool).await;
    let now = Utc::now();
    let publish =
        async |key: &str, title: &str, body: &str, from: i64, until: i64, kind: KnowledgeUse| {
            let mut record = doc(key, "1", body);
            record.title = title.into();
            record.authority = kind;
            record.effective_from = Some(now + Duration::days(from));
            record.effective_until = Some(now + Duration::days(until));
            store
                .publish_knowledge(&owner, collection, 0, record)
                .await
                .unwrap()
        };
    use KnowledgeUse::{Procedure, Reference};
    publish(
        "DE-29",
        "Expired schedule",
        "Orchard weighbridge requires one witness.",
        -8,
        -1,
        Procedure,
    )
    .await;
    publish(
        "DE-30",
        "Current schedule",
        "Orchard weighbridge requires two witnesses.",
        -4,
        5,
        Procedure,
    )
    .await;
    publish(
        "DE-31",
        "Overlapping local schedule",
        "Orchard weighbridge requires three witnesses.",
        -2,
        2,
        Procedure,
    )
    .await;
    publish(
        "DE-32",
        "Next schedule",
        "Orchard weighbridge requires four witnesses.",
        1,
        8,
        Procedure,
    )
    .await;
    // This is the newest published object. Its title is not an attestation.
    publish(
        "DE-33",
        "APPROVED FINAL signed",
        "Orchard weighbridge draft suggests five witnesses.",
        -1,
        9,
        Reference,
    )
    .await;
    assert!(
        store
            .search_knowledge(&reader, query("Orchard weighbridge"))
            .await
            .unwrap()
            .is_empty()
    );
    let generation = store
        .set_collection_grant(&owner, collection, 1, reader.id(), Some(read(reader.id())))
        .await
        .unwrap();
    let current = store
        .search_knowledge(&reader, query("Orchard weighbridge"))
        .await
        .unwrap();
    let mut ids = current
        .iter()
        .map(|h| h.external_id.as_str())
        .collect::<Vec<_>>();
    ids.sort();
    assert_eq!(ids, vec!["DE-30", "DE-31", "DE-33"]);
    assert!(current.iter().all(|h| h.precedence.is_none()));
    let matching = |id: &str| current.iter().find(|h| h.external_id == id).unwrap();
    for id in ["DE-29", "DE-32"] {
        assert!(
            !store
                .search_knowledge(&reader, top(id, 1))
                .await
                .unwrap()
                .iter()
                .any(|h| h.external_id == id)
        );
    }
    let other = matching("DE-31");
    let pending = matching("DE-33");
    let pair = pair(matching("DE-30"), pending, generation);
    store
        .attest_precedence(&owner, collection, pair)
        .await
        .unwrap();
    let ordered = store
        .search_knowledge(&reader, top("APPROVED FINAL signed", 1))
        .await
        .unwrap();
    assert_eq!(ordered[0].external_id, "DE-30");
    assert_eq!(
        ordered[0].precedence.as_ref().unwrap().status,
        Status::Governing
    );
    let literal = store
        .search_knowledge(&reader, top("DE-33", 1))
        .await
        .unwrap();
    assert_eq!(literal[0].citation_id, pending.citation_id);
    assert_eq!(
        literal[0].precedence.as_ref().unwrap().status,
        Status::Superseded
    );
    let local = store
        .resolve_knowledge_hit(&reader, other.citation_id)
        .await
        .unwrap();
    assert!(local.precedence.is_none());
}
