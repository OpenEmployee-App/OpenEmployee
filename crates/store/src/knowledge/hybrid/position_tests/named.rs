use super::*;
use crate::precedence::{Attestation, Passage};

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_owner_choice_resolves_only_the_two_named_sections(pool: sqlx::PgPool) {
    let case = Setup::new(pool).await;
    let (store, owner, collection) = (&case.store, &case.admin, case.collection);
    let question = "Where does the procedure “Uniform exchange” send “Repairs”?";
    let make = |key: &str, desk: &str| KnowledgeDocument {
        external_id: key.into(),
        source_revision: "v1".into(),
        title: "Uniform exchange".into(),
        url: None,
        authority: KnowledgeUse::Procedure,
        effective_from: None,
        effective_until: None,
        records: vec![
            KnowledgeRecord {
                locator: "Repairs".into(),
                text: format!("Desk: {desk}"),
            },
            KnowledgeRecord {
                locator: "Returns".into(),
                text: "Queue at reception.".into(),
            },
        ],
    };
    let mut note = make("NOTE-34", "West");
    note.title = "Someone asked".into();
    note.authority = KnowledgeUse::Communication;
    note.records = vec![KnowledgeRecord {
        locator: "Inbox".into(),
        text: question.into(),
    }];
    for doc in [make("UNI-81", "Indigo"), make("UNI-22", "Jade"), note] {
        store
            .publish_knowledge(owner, collection, 0, doc)
            .await
            .unwrap();
    }
    let shadow = case.scope().await;
    let batch = store.hybrid_index_batch(&shadow).await.unwrap();
    case.commit(&shadow, &batch).await.unwrap();
    store
        .activate_search_generation(owner, collection, case.generation, None)
        .await
        .unwrap();
    let find = |key: &str| {
        batch
            .iter()
            .find(|h| h.external_id == key && h.locator != "Returns")
            .unwrap()
    };
    let [current, old, memo] = ["UNI-81", "UNI-22", "NOTE-34"].map(find);
    let locate = async |text: &str| {
        let mut tx = store.postgres().begin().await.unwrap();
        references::section(&mut tx, owner.id(), text, Some(collection), None)
            .await
            .unwrap()
            .map(|h| h.citation_id)
    };
    assert_eq!(locate(question).await, None);
    let decision = Attestation {
        id: Uuid::new_v4(),
        generation: current.generation,
        governing: Passage::from(current),
        alternative: Passage::from(old),
    };
    let epoch = store
        .attest_precedence(owner, collection, decision.clone())
        .await
        .unwrap();
    let scope = store
        .hybrid_scope(owner, collection, None, false)
        .await
        .unwrap();
    let lexical = store
        .search_knowledge(
            owner,
            KnowledgeQuery {
                query: question.into(),
                collection_id: Some(collection),
                limit: Some(1),
            },
        )
        .await
        .unwrap();
    let fused = store
        .fuse_hybrid(&scope, question, &[vec![memo.citation_id]])
        .await
        .unwrap();
    let reranked = store
        .order_hybrid_results(
            &scope,
            &[memo.citation_id, current.citation_id],
            question,
            1,
        )
        .await
        .unwrap();
    assert_eq!(lexical[0].citation_id, current.citation_id);
    assert_eq!(fused[0].citation_id, current.citation_id);
    assert_eq!(reranked, [current.citation_id]);
    assert_eq!(
        locate("“Repairs” in “Uniform exchange”").await,
        Some(current.citation_id)
    );
    for text in [
        "“Uniform exchange”",
        "“Returns” in “Uniform exchange”",
        "“Uniform exchange” and “Inbox”",
    ] {
        assert_eq!(locate(text).await, None, "{text}");
    }
    for key in ["UNI-03", question] {
        let mut extra = make(key, "Coral");
        if key == question {
            extra.title = "Direct lookup".into();
        }
        let third = store
            .publish_knowledge(owner, collection, 0, extra)
            .await
            .unwrap();
        assert_eq!(locate(question).await, None);
        store
            .remove_knowledge(owner, collection, third.object_id, 1)
            .await
            .unwrap();
        assert_eq!(locate(question).await, Some(current.citation_id));
    }
    store
        .withdraw_precedence(owner, collection, decision.id, epoch)
        .await
        .unwrap();
    assert_eq!(locate(question).await, None);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_requested_procedure_and_a_message_can_share_a_title(pool: sqlx::PgPool) {
    let case = Setup::new(pool).await;
    let store = &case.store;
    let scenarios = [
        (
            "Gallery loans",
            "Returns",
            "Under the procedure “Gallery loans”, where do “Returns” go?",
        ),
        (
            "Cadres en prêt",
            "Retours",
            "Selon la procédure « Cadres en prêt », quel guichet pour « Retours » ?",
        ),
        (
            "展示品の貸出",
            "返却",
            "手順書「展示品の貸出」の「返却」ではどこに届けますか？",
        ),
        (
            "Préstamos del museo",
            "Devoluciones",
            "¿Dónde indica el procedimiento «Préstamos del museo» que van las «Devoluciones»?",
        ),
        (
            "Ausleihverkehr",
            "Rückgabe",
            "Wohin geht die „Rückgabe“ laut Verfahrensanweisung „Ausleihverkehr“?",
        ),
        (
            "Empréstimos de obras",
            "Devolução",
            "No procedimento «Empréstimos de obras», qual é o balcão de «Devolução»?",
        ),
        (
            "名画外借",
            "归还",
            "根据规程《名画外借》，「归还」应送往哪里？",
        ),
        (
            "작품 대여",
            "반납",
            "절차서 「작품 대여」의 「반납」 장소는 어디입니까?",
        ),
        (
            "إعارة اللوحات",
            "الإرجاع",
            "وفق الإجراء «إعارة اللوحات»، أين نرسل «الإرجاع»؟",
        ),
        (
            "चित्र ऋण",
            "वापसी",
            "प्रक्रिया “चित्र ऋण” में “वापसी” किस काउंटर पर होती है?",
        ),
    ];
    for (i, (title, heading, query)) in scenarios.iter().enumerate() {
        for (key, kind, text) in [
            ("rules", KnowledgeUse::Procedure, "Reception B.".to_string()),
            (
                "chat",
                KnowledgeUse::Communication,
                format!("{query} {query} Reception D."),
            ),
        ] {
            store
                .publish_knowledge(
                    &case.admin,
                    case.collection,
                    0,
                    KnowledgeDocument {
                        external_id: format!("{key}_{i}"),
                        title: title.to_string(),
                        source_revision: "1".into(),
                        authority: kind,
                        url: None,
                        effective_from: None,
                        effective_until: None,
                        records: vec![KnowledgeRecord {
                            locator: heading.to_string(),
                            text,
                        }],
                    },
                )
                .await
                .unwrap();
        }
    }
    let shadow = case.scope().await;
    let batch = store.hybrid_index_batch(&shadow).await.unwrap();
    case.commit(&shadow, &batch).await.unwrap();
    store
        .activate_search_generation(&case.admin, case.collection, case.generation, None)
        .await
        .unwrap();
    let scope = store
        .hybrid_scope(&case.admin, case.collection, None, false)
        .await
        .unwrap();
    let mut missed = vec![];
    for (i, (title, _, query)) in scenarios.iter().enumerate() {
        let id = |key: &str| {
            batch
                .iter()
                .find(|p| p.external_id == format!("{key}_{i}"))
                .unwrap()
                .citation_id
        };
        let (procedure, chat) = (id("rules"), id("chat"));
        let lexical = store
            .search_knowledge(
                &case.admin,
                KnowledgeQuery {
                    query: query.to_string(),
                    collection_id: Some(case.collection),
                    limit: Some(1),
                },
            )
            .await
            .unwrap();
        let fused = store
            .fuse_hybrid(&scope, query, &[vec![chat]])
            .await
            .unwrap();
        let final_order = store
            .order_hybrid_results(&scope, &[chat, procedure], query, 2)
            .await
            .unwrap();
        for (stage, result) in [
            ("lexical", lexical[0].citation_id),
            ("fusion", fused[0].citation_id),
            ("rerank", final_order[0]),
        ] {
            if result != procedure {
                missed.push((title, stage));
            }
        }
        assert!(fused.iter().all(|p| p.precedence.is_none()));
        assert!(final_order.contains(&chat));
        // Without a named class, two visible objects remain ambiguous.
        for text in [format!("Explain “{title}”"), format!("chat_{i}")] {
            let fallback = store
                .order_hybrid_results(&scope, &[chat, procedure], &text, 1)
                .await
                .unwrap();
            assert_eq!(fallback, [chat], "{text}");
        }
    }
    assert!(missed.is_empty(), "wrong source: {missed:?}");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn verified_document_aliases_survive_reranking_until_they_become_ambiguous_or_retire(
    pool: sqlx::PgPool,
) {
    use crate::graph::{Alias, AliasKind, Claim, EntityInput, EntityKind};
    let case = Setup::new(pool).await;
    let store = &case.store;
    let team = case.collection;
    let owner = &case.admin;
    let alias = "荷渡し手順";
    for (id, title, body) in [
        ("manual", "Receiving docks", "Go to south gate."),
        ("memo", "Daily memo", "荷渡し手順: use north gate."),
        ("update", "New bay", "Use the west gate."),
    ] {
        store
            .publish_knowledge(
                owner,
                team,
                0,
                KnowledgeDocument {
                    external_id: id.into(),
                    source_revision: "r1".into(),
                    title: title.into(),
                    authority: KnowledgeUse::Procedure,
                    url: None,
                    effective_from: None,
                    effective_until: None,
                    records: vec![KnowledgeRecord {
                        locator: "Main".into(),
                        text: body.into(),
                    }],
                },
            )
            .await
            .unwrap();
    }
    let shadow = case.scope().await;
    let batch = store.hybrid_index_batch(&shadow).await.unwrap();
    case.commit(&shadow, &batch).await.unwrap();
    store
        .activate_search_generation(owner, team, case.generation, None)
        .await
        .unwrap();
    let [manual, memo, update] =
        ["manual", "memo", "update"].map(|s| batch.iter().find(|h| h.external_id == s).unwrap());
    let current = async || store.hybrid_scope(owner, team, None, false).await.unwrap();
    let first = async |text: &str, target: Uuid| {
        store
            .order_hybrid_results(&current().await, &[memo.citation_id, target], text, 1)
            .await
            .unwrap()[0]
    };
    let mut entry = EntityInput {
        id: Uuid::new_v4(),
        expected_revision: 0,
        external_key: "receiving".into(),
        kind: EntityKind::Document,
        name: "Site instructions".into(),
        aliases: vec![
            Alias {
                name: alias.into(),
                kind: AliasKind::Translation,
                language: Some("ja".into()),
            },
            Alias {
                name: "memo".into(),
                kind: AliasKind::Abbreviation,
                language: None,
            },
            Alias {
                name: "Daily memo".into(),
                kind: AliasKind::Historical,
                language: None,
            },
        ],
        verified: false,
        citation_id: manual.citation_id,
    };
    entry.expected_revision = store.save_entity(owner, team, entry.clone()).await.unwrap();
    assert_eq!(first(alias, manual.citation_id).await, memo.citation_id);
    entry.verified = true;
    let version = store.save_entity(owner, team, entry.clone()).await.unwrap();
    assert_eq!(first(alias, manual.citation_id).await, manual.citation_id);
    assert_eq!(
        first("Daily memo", manual.citation_id).await,
        memo.citation_id
    );
    assert_eq!(first("memo", manual.citation_id).await, memo.citation_id);
    let fusion = store
        .fuse_hybrid(&current().await, alias, &[vec![memo.citation_id]])
        .await
        .unwrap();
    assert_eq!(fusion[0].citation_id, manual.citation_id);
    assert!(fusion[0].precedence.is_none());
    let mut namesake = entry.clone();
    namesake.id = Uuid::new_v4();
    namesake.expected_revision = 0;
    namesake.external_key = "other-site".into();
    namesake.kind = EntityKind::Project;
    namesake.citation_id = memo.citation_id;
    namesake.verified = false;
    store
        .save_entity(owner, team, namesake.clone())
        .await
        .unwrap();
    assert_eq!(first(alias, manual.citation_id).await, memo.citation_id);
    store
        .retire_claim(owner, team, Claim::Entity, namesake.id, 1)
        .await
        .unwrap();
    store
        .attest_precedence(
            owner,
            team,
            Attestation {
                id: Uuid::new_v4(),
                generation: manual.generation,
                governing: Passage::from(update),
                alternative: Passage::from(manual),
            },
        )
        .await
        .unwrap();
    assert_eq!(first(alias, update.citation_id).await, update.citation_id);
    assert_eq!(first("memo", update.citation_id).await, memo.citation_id);
    store
        .retire_claim(owner, team, Claim::Entity, entry.id, version)
        .await
        .unwrap();
    assert_eq!(first(alias, update.citation_id).await, memo.citation_id);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_named_question_finds_the_amended_section_before_cross_references(pool: sqlx::PgPool) {
    let case = Setup::new(pool).await;
    let store = &case.store;
    let collection = case.collection;
    for (id, title, sections) in [
        (
            "VTR-804",
            "Vineyard instructions",
            vec![
                ("Storage", "Place leaves on the left."),
                ("Shipment", "Put berries on the right."),
            ],
        ),
        (
            "CAR-38",
            "Loading update",
            vec![("Berries", "Wrap each punnet separately.")],
        ),
        (
            "VTR-8041",
            "Shipment VTR-804",
            vec![(
                "Message",
                "Who can explain the shipment requirement in VTR-804?",
            )],
        ),
    ] {
        let doc = KnowledgeDocument {
            external_id: id.into(),
            source_revision: "r1".into(),
            title: title.into(),
            url: None,
            authority: KnowledgeUse::Procedure,
            effective_from: None,
            effective_until: None,
            records: sections
                .iter()
                .map(|(s, t)| KnowledgeRecord {
                    locator: (*s).into(),
                    text: (*t).into(),
                })
                .collect(),
        };
        store
            .publish_knowledge(&case.admin, collection, 0, doc)
            .await
            .unwrap();
    }
    let shadow = case.scope().await;
    let batch = store.hybrid_index_batch(&shadow).await.unwrap();
    case.commit(&shadow, &batch).await.unwrap();
    store
        .activate_search_generation(&case.admin, collection, case.generation, None)
        .await
        .unwrap();
    let find = |key: &str| batch.iter().find(|r| r.locator == key).unwrap();
    let [storage, shipment, amendment, note] =
        ["Storage", "Shipment", "Berries", "Message"].map(find);
    let query = "What is the shipment requirement in (vtr-804)?";
    let search = async |text: &str| {
        store
            .search_knowledge(
                &case.admin,
                KnowledgeQuery {
                    query: text.into(),
                    collection_id: Some(collection),
                    limit: Some(1),
                },
            )
            .await
            .unwrap()[0]
            .citation_id
    };
    assert_eq!(search(query).await, shipment.citation_id);
    assert_eq!(
        search("Which crates are covered by VTR-804?").await,
        storage.citation_id
    );
    store
        .attest_precedence(
            &case.admin,
            collection,
            Attestation {
                id: Uuid::new_v4(),
                generation: shipment.generation,
                governing: Passage::from(amendment),
                alternative: Passage::from(shipment),
            },
        )
        .await
        .unwrap();
    assert_eq!(search(query).await, amendment.citation_id);
    assert_eq!(search("VTR-804").await, storage.citation_id);
    let scope = store
        .hybrid_scope(&case.admin, collection, None, false)
        .await
        .unwrap();
    let ranked = store
        .fuse_hybrid(
            &scope,
            query,
            &[vec![note.citation_id, shipment.citation_id]],
        )
        .await
        .unwrap();
    assert_eq!(ranked[0].citation_id, amendment.citation_id);
    let ordered = store
        .order_hybrid_results(&scope, &[note.citation_id, amendment.citation_id], query, 1)
        .await
        .unwrap();
    assert_eq!(ordered, [amendment.citation_id]);
    let title_query = "In “Vineyard instructions”, what does “Shipment” require?";
    let title_ranked = store
        .fuse_hybrid(
            &scope,
            title_query,
            &[vec![note.citation_id, storage.citation_id]],
        )
        .await
        .unwrap();
    assert_eq!(title_ranked[0].citation_id, amendment.citation_id);
    let final_order = store
        .order_hybrid_results(
            &scope,
            &[note.citation_id, storage.citation_id, amendment.citation_id],
            title_query,
            1,
        )
        .await
        .unwrap();
    assert_eq!(final_order, [amendment.citation_id]);
    // Wording from another section must not displace an exact heading.
    for question in [
        "In VTR-804, should we place leaves on the left for “Shipment”?",
        "「VTR-804」の「Shipment」でも Place leaves on the left ですか？",
    ] {
        assert_eq!(search(question).await, amendment.citation_id, "{question}");
        let ranked = store
            .fuse_hybrid(&scope, question, &[vec![storage.citation_id]])
            .await
            .unwrap();
        assert_eq!(ranked[0].citation_id, amendment.citation_id);
        assert_eq!(
            store
                .order_hybrid_results(
                    &scope,
                    &[storage.citation_id, amendment.citation_id],
                    question,
                    1,
                )
                .await
                .unwrap(),
            [amendment.citation_id]
        );
    }
    for question in [
        "In VTR-804, should we place leaves on the left for “Shipment” or “Storage”?",
        "In VTR-804, should we place leaves on the left for “Customs”?",
        "In VTR-804, should we place leaves on the left for “Shipment?",
    ] {
        assert_eq!(search(question).await, storage.citation_id, "{question}");
    }
    // The cross-reference wins both remote channels. A compact, explicitly
    // delimited question still identifies the manual and the amended section.
    let question = "「VTR-804」の Shipment は？";
    let rows = store
        .fuse_hybrid(&scope, question, &[vec![note.citation_id]])
        .await
        .unwrap();
    assert_eq!(rows[0].citation_id, amendment.citation_id);
    let ordered = store
        .order_hybrid_results(
            &scope,
            &[note.citation_id, amendment.citation_id],
            question,
            1,
        )
        .await
        .unwrap();
    assert_eq!(ordered, [amendment.citation_id]);
}
