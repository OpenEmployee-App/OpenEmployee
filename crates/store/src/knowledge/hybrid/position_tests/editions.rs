use super::*;
use crate::precedence::{Attestation, Passage};

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn procedural_search_respects_withdrawn_header_and_exact_subject(pool: sqlx::PgPool) {
    let case = Setup::new(pool).await;
    let store = &case.store;
    for doc in [
        edition(
            "TUG-17",
            "Pilot exchange",
            "Dock",
            "Exchange launch P47 at the stone pier.",
        ),
        edition(
            "TUG-21",
            "Pilot exchange",
            "Dock",
            "This procedure is no longer in force. Exchange launch P47 at the green pier.",
        ),
        edition(
            "TUG-22",
            "Pilot exchange",
            "Dock",
            "Exchange launch P470 at the green pier.",
        ),
        edition(
            "TUG-23",
            "Pilot exchange",
            "Dock",
            "This handbook describes when a procedure is no longer in force. Exchange launch P47.",
        ),
    ] {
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
    let scope = store
        .hybrid_scope(&case.admin, case.collection, None, false)
        .await
        .unwrap();
    let id = |name| {
        batch
            .iter()
            .find(|h| h.external_id == name)
            .unwrap()
            .citation_id
    };
    let [guide, retired, neighbor, mention] = ["TUG-17", "TUG-21", "TUG-22", "TUG-23"].map(id);
    let order = async |ids: &[Uuid], q: &str| {
        store
            .order_hybrid_results(&scope, ids, q, ids.len())
            .await
            .unwrap()
    };
    let topic = "Pilot exchange P47";
    assert_eq!(order(&[retired, guide], topic).await, [guide, retired]);
    assert_eq!(order(&[neighbor, guide], topic).await, [guide, neighbor]);
    assert_eq!(
        order(&[neighbor, guide, retired], topic).await,
        [guide, neighbor, retired]
    );
    for q in [
        "Pilot exchange P47 green pier",
        "Pilot exchange P47 prior",
        "TUG-21",
    ] {
        assert_eq!(order(&[retired, guide], q).await, [retired, guide]);
    }
    for q in [
        "Pilot exchange P470",
        "P47 P470",
        "TUG-22",
        "P47 green pier",
    ] {
        assert_eq!(order(&[neighbor, guide], q).await, [neighbor, guide]);
    }
    assert_eq!(order(&[mention, guide], topic).await, [mention, guide]);
    assert_eq!(
        order(&[neighbor, retired], topic).await,
        [neighbor, retired]
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn repeated_instructions_leave_space_for_a_current_disagreement(pool: sqlx::PgPool) {
    let case = Setup::new(pool).await;
    let store = &case.store;
    let title = "Parcel routing";
    let rule = "Campus: Ardo\nGate: Birch";
    for (name, heading, body) in [
        ("annex", title, "Campus: Laine\nGate: Elm"),
        ("alternate", title, "Gate: Juniper\nCampus: Ardo"),
        ("mirror", title, rule),
        ("manual", title, rule),
        (
            "draft",
            "PARcEl  Routing",
            "Campus: Ardo\nDocument status: Draft\nGate: Oak",
        ),
    ] {
        store
            .publish_knowledge(
                &case.admin,
                case.collection,
                0,
                edition(name, heading, "Morning", body),
            )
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
    let scope = store
        .hybrid_scope(&case.admin, case.collection, None, false)
        .await
        .unwrap();
    let id = |name| {
        batch
            .iter()
            .find(|h| h.external_id == name)
            .unwrap()
            .citation_id
    };
    let [manual, mirror, alternative, other, draft] =
        ["manual", "mirror", "alternate", "annex", "draft"].map(id);
    let q = "Parcel routing gate";
    let ordered = async |ids: &[Uuid], query: &str, limit| {
        store
            .order_hybrid_results(&scope, ids, query, limit)
            .await
            .unwrap()
    };
    // Case and spacing vary between exports. Only the draft is provisional.
    assert_eq!(ordered(&[draft, manual], q, 1).await, [manual]);
    let inputs = [manual, mirror, other, alternative];
    for query in [
        "mirror",
        "Parcel routing campus",
        "Parcel routing gate Birch",
    ] {
        let expected = if query == "mirror" {
            [mirror, manual]
        } else {
            [manual, mirror]
        };
        assert_eq!(ordered(&inputs, query, 2).await, expected, "{query}");
    }
    let lexical = store
        .search_knowledge(
            &case.admin,
            KnowledgeQuery {
                collection_id: Some(case.collection),
                query: q.into(),
                limit: Some(2),
            },
        )
        .await
        .unwrap();
    let fused = store
        .fuse_hybrid(&scope, q, &[vec![manual, mirror]])
        .await
        .unwrap();
    let reranked = ordered(&inputs, q, 2).await;
    let lost = [
        (
            "lexical",
            lexical.iter().any(|h| h.citation_id == alternative),
        ),
        (
            "fusion",
            fused.iter().take(2).any(|h| h.citation_id == alternative),
        ),
        ("rerank", reranked == [manual, alternative]),
    ]
    .into_iter()
    .filter_map(|(stage, ok)| (!ok).then_some(stage))
    .collect::<Vec<_>>();
    let labels = lexical
        .iter()
        .map(|h| h.external_id.as_str())
        .collect::<Vec<_>>();
    assert!(
        lost.is_empty(),
        "missing alternative: {lost:?}; keyword results: {labels:?}"
    );
    assert_eq!(
        ordered(&inputs, q, 4).await,
        [manual, alternative, other, mirror]
    );
    assert_eq!(
        ordered(&[alternative, manual, mirror], q, 2).await,
        [alternative, manual]
    );
    assert!(lexical.iter().chain(&fused).all(|h| h.precedence.is_none()));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_edition_disclaimer_inside_a_form_survives_both_ranking_stages(pool: sqlx::PgPool) {
    let case = Setup::new(pool).await;
    let store = &case.store;
    let forms = [
        (
            "Sortie des cadres",
            "Quai",
            "Statut du document : brouillon",
        ),
        ("花市場", "受取口", "文書の状態：下書き"),
        ("Keramikversand", "Abholung", "Dokumentstatus: Entwurf"),
        ("تسليم الكتب", "المدخل", "حالة المستند: مسودة"),
    ];
    for (i, (title, field, notice)) in forms.iter().enumerate() {
        let mut documents = [
            edition(
                &format!("form-{i}"),
                title,
                "I",
                &format!("Site: Oso\n{field}: Cobalt"),
            ),
            edition(
                &format!("edit-{i}"),
                title,
                "I",
                &format!("Site: Oso\n{notice}\n{field}: Ochre"),
            ),
        ];
        if i % 2 == 1 {
            documents.reverse();
        }
        for doc in documents {
            store
                .publish_knowledge(&case.admin, case.collection, 0, doc)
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
    let mut misplaced = Vec::new();
    for (i, (title, field, _)) in forms.iter().enumerate() {
        let id = |key: &str| {
            batch
                .iter()
                .find(|r| r.external_id == format!("{key}-{i}"))
                .unwrap()
                .citation_id
        };
        let (base, edit) = (id("form"), id("edit"));
        let query = format!("{title} {field}");
        let lexical = store
            .search_knowledge(
                &case.admin,
                KnowledgeQuery {
                    collection_id: Some(case.collection),
                    query: query.clone(),
                    limit: Some(1),
                },
            )
            .await
            .unwrap();
        let fused = store
            .fuse_hybrid(&scope, &query, &[vec![edit]])
            .await
            .unwrap();
        let ordered = store
            .order_hybrid_results(&scope, &[edit, base], &query, 2)
            .await
            .unwrap();
        for (stage, first) in [
            ("lexical", lexical[0].citation_id),
            ("fusion", fused[0].citation_id),
            ("rerank", ordered[0]),
        ] {
            if first != base {
                misplaced.push((title, stage));
            }
        }
        assert!(fused.iter().all(|h| h.precedence.is_none()));
        assert!(ordered.contains(&edit) && ordered.contains(&base));
        for specific in [format!("edit-{i}"), format!("{query} Ochre")] {
            assert_eq!(
                store
                    .order_hybrid_results(&scope, &[edit, base], &specific, 1)
                    .await
                    .unwrap(),
                [edit]
            );
        }
    }
    assert!(misplaced.is_empty(), "{misplaced:?}");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_newer_claim_without_applicable_document_status_cannot_decide_a_conflict(
    pool: sqlx::PgPool,
) {
    let case = Setup::new(pool).await;
    let store = &case.store;
    let title = "Gallery transport";
    let section = "Weekday";
    for (name, text) in [
        ("base", "Site: Oak\nCrate: Green"),
        (
            "pending",
            "Site: Oak\nPublication status: Draft\nCrate: Grey",
        ),
        ("other", "Site: Elm\nCrate: Green"),
        (
            "claimed",
            "Site: Oak\nPublication status: APPROVED\nCrate: Red",
        ),
        ("task", "Site: Oak\nOrder status: Draft\nCrate: Gold"),
        (
            "mixed",
            "Site: Oak\nDocument status: Draft\nPublication status: Live\nCrate: White",
        ),
        ("unsigned", "Site: Oak\nCrate: Orange"),
        ("message", "Site: Oak\nCrate: Purple"),
    ] {
        let mut doc = edition(name, title, section, text);
        if name == "message" {
            doc.authority = KnowledgeUse::Communication;
        }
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
    let scope = store
        .hybrid_scope(&case.admin, case.collection, None, false)
        .await
        .unwrap();
    let item = |name| batch.iter().find(|h| h.external_id == name).unwrap();
    let query = "Gallery transport crate";
    for (first, second, q) in [
        ("pending", "other", query),
        ("pending", "message", query),
        ("pending", "base", "Gallery transport"),
        ("pending", "base", "Compare crate options"),
        ("task", "base", query),
        ("mixed", "base", query),
        ("base", "claimed", query),
        ("base", "unsigned", query),
        ("unsigned", "base", query),
    ] {
        let ids = [item(first).citation_id, item(second).citation_id];
        let ordered = store
            .order_hybrid_results(&scope, &ids, q, 2)
            .await
            .unwrap();
        assert_eq!(ordered, ids, "{first} and {second} for {q}");
    }
    let selected = item("pending");
    let previous = item("base");
    store
        .attest_precedence(
            &case.admin,
            case.collection,
            Attestation {
                id: Uuid::new_v4(),
                generation: selected.generation,
                governing: Passage::from(selected),
                alternative: Passage::from(previous),
            },
        )
        .await
        .unwrap();
    let scope = store
        .hybrid_scope(&case.admin, case.collection, None, false)
        .await
        .unwrap();
    let ordered = store
        .order_hybrid_results(
            &scope,
            &[previous.citation_id, selected.citation_id],
            query,
            1,
        )
        .await
        .unwrap();
    assert_eq!(ordered, [selected.citation_id]);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn interrupted_editions_keep_independent_positions_and_requested_details(pool: sqlx::PgPool) {
    let case = Setup::new(pool).await;
    let store = &case.store;
    let title = "Rigging handover";
    let section = "Night shift";
    for doc in [
        edition(
            "CRN-38",
            title,
            section,
            "Hand the log to the yard manager.",
        ),
        edition("CRN-45", title, "Day shift", "Send the log to operations."),
        edition(
            "CRN-71",
            title,
            section,
            "Status: Draft\nHand the log to the guard.",
        ),
        edition(
            "CRN-72",
            "RIGGING handover — superseded",
            section,
            "Hand the log to the guard.",
        ),
        edition(
            "CRN-73",
            title,
            section,
            "Status: Withdrawn. Use the old locker key.",
        ),
        edition(
            "CRN-74",
            title,
            section,
            "Status: Draft permits are reviewed in the office.",
        ),
        edition(
            "CRN-75",
            "Rigging handover - West",
            section,
            "Hand the log to the depot.",
        ),
        edition(
            "CRN-76",
            "RIGGING handover — SUPERSEDED",
            section,
            "Hand the log to the guard.",
        ),
        edition(
            "CRN-77",
            "DrAfT | RIGGING handover",
            section,
            "Hand the log to the guard.",
        ),
    ] {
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
    let scope = store
        .hybrid_scope(&case.admin, case.collection, None, false)
        .await
        .unwrap();
    let id = |name: &str| {
        batch
            .iter()
            .find(|h| h.external_id == name)
            .unwrap()
            .citation_id
    };
    let from = async |name: &str, query: &str| {
        store
            .order_hybrid_results(&scope, &[id(name), id("CRN-45"), id("CRN-38")], query, 3)
            .await
            .unwrap()
    };
    for name in ["CRN-71", "CRN-72", "CRN-73", "CRN-76", "CRN-77"] {
        assert_eq!(
            from(name, title).await,
            [id("CRN-38"), id("CRN-45"), id(name)],
            "{name}"
        );
        for q in [name, "Earlier rigging handover", "Compare rigging handover"] {
            assert_eq!(from(name, q).await[0], id(name), "{name}: {q}");
        }
    }
    for name in ["CRN-74", "CRN-75"] {
        assert_eq!(from(name, title).await[0], id(name));
    }
    assert_eq!(from("CRN-71", "guard").await[0], id("CRN-71"));
    let ordered = store
        .order_hybrid_results(
            &scope,
            &[id("CRN-72"), id("CRN-71"), id("CRN-38")],
            title,
            1,
        )
        .await
        .unwrap();
    assert_eq!(ordered, [id("CRN-38")]);
}

fn edition(id: &str, title: &str, section: &str, text: &str) -> KnowledgeDocument {
    KnowledgeDocument {
        external_id: id.into(),
        title: title.into(),
        source_revision: "1".into(),
        authority: KnowledgeUse::Procedure,
        url: None,
        effective_from: None,
        effective_until: None,
        records: vec![KnowledgeRecord {
            locator: section.into(),
            text: text.into(),
        }],
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn draft_edition_remains_searchable_without_outranking_the_procedure(pool: sqlx::PgPool) {
    let case = Setup::new(pool).await;
    let store = &case.store;
    let title = "Ferry boarding";
    let section = "Foot passengers";
    for doc in [
        edition("NAV-704", title, section, "Wait at the blue rail."),
        edition(
            "NAV-708",
            title,
            section,
            "Status: Draft\nFerry boarding requires a wristband.",
        ),
        edition("NAV-709", title, "Bicycles", "Use the ramp."),
        edition(
            "NAV-710",
            "Ferry parking",
            section,
            "Report to the attendant.",
        ),
        edition(
            "NAV-711",
            title,
            section,
            "The guide describes a draft of the card.",
        ),
    ] {
        store
            .publish_knowledge(&case.admin, case.collection, 0, doc)
            .await
            .unwrap();
    }
    // Distinct bilingual catalogs use the same section name and machine
    // label; the submitted title carries the edition, never authority.
    let headings = [
        ("Bagages", "[Brouillon] Bagages", "brouillon des bagages"),
        ("Verladung", "Verladung (Entwurf)", "früher Verladung"),
        (
            "Desembarque",
            "Rascunho: Desembarque",
            "desembarque anterior",
        ),
        ("检票", "【草案】检票", "检票草案"),
        ("乗船", "乗船【下書き】", "以前の乗船"),
        ("환불", "[초안] 환불", "이전 환불"),
        ("الأمتعة", "مسودة: الأمتعة", "مسودة الأمتعة"),
        ("प्रवेश", "प्रवेश (मसौदा)", "प्रवेश मसौदा"),
    ];
    for (i, (topic, proposed, _)) in headings.iter().enumerate() {
        for (variant, heading) in [("base", *topic), ("edit", *proposed)] {
            store
                .publish_knowledge(
                    &case.admin,
                    case.collection,
                    0,
                    edition(
                        &format!("section-{i}-{variant}"),
                        heading,
                        section,
                        "Port map",
                    ),
                )
                .await
                .unwrap();
        }
    }
    let mut dated = edition("NAV-712", title, section, "Wait at the south quay.");
    dated.effective_from = Some(chrono::Utc::now() - chrono::Duration::days(3));
    store
        .publish_knowledge(&case.admin, case.collection, 0, dated)
        .await
        .unwrap();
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
    let find = |id: &str| batch.iter().find(|r| r.external_id == id).unwrap();
    let [guide, draft, bikes, parking, mention] =
        ["NAV-704", "NAV-708", "NAV-709", "NAV-710", "NAV-711"].map(find);
    // A semantic-only query is also used without a reranking processor.
    let fused = store
        .fuse_hybrid(
            &scope,
            "priority embarkation",
            &[vec![draft.citation_id, guide.citation_id]],
        )
        .await
        .unwrap();
    assert_eq!(fused, [guide.clone(), draft.clone()]);
    let order = async |first: &KnowledgeHit, second: &KnowledgeHit, query: &str| {
        let ids = [first.citation_id, second.citation_id];
        store
            .order_hybrid_results(&scope, &ids, query, 2)
            .await
            .unwrap()
    };
    for (first, second) in [(draft, guide), (guide, draft)] {
        let ids = order(first, second, "Ferry boarding").await;
        assert_eq!(ids, [guide.citation_id, draft.citation_id]);
        let hits = store.finish_hybrid(&scope, &ids, 1).await.unwrap();
        assert!(hits.iter().all(|r| r.precedence.is_none()));
    }
    for q in [
        "nav-708",
        "previous ferry boarding",
        "ferry boarding draft",
        "wristband",
    ] {
        assert_eq!(order(draft, guide, q).await[0], draft.citation_id, "{q}");
    }
    for other in [bikes, parking, find("NAV-712")] {
        assert_eq!(order(draft, other, title).await[0], draft.citation_id);
    }
    for (i, (topic, _, historical)) in headings.iter().enumerate() {
        let base = find(&format!("section-{i}-base"));
        let edit = find(&format!("section-{i}-edit"));
        assert_eq!(
            order(edit, base, topic).await,
            [base.citation_id, edit.citation_id],
            "{topic}"
        );
        assert_eq!(
            order(edit, base, historical).await,
            [edit.citation_id, base.citation_id],
            "{historical}"
        );
    }
    assert_eq!(order(mention, guide, title).await[0], mention.citation_id);
    store
        .attest_precedence(
            &case.admin,
            case.collection,
            Attestation {
                id: Uuid::new_v4(),
                generation: draft.generation,
                governing: Passage::from(draft),
                alternative: Passage::from(guide),
            },
        )
        .await
        .unwrap();
    let scope = store
        .hybrid_scope(&case.admin, case.collection, None, false)
        .await
        .unwrap();
    let ids = store
        .order_hybrid_results(&scope, &[guide.citation_id, draft.citation_id], title, 1)
        .await
        .unwrap();
    assert_eq!(ids, [draft.citation_id]);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn ordinary_unresolved_pair_is_clustered_at_the_precedence_window(pool: sqlx::PgPool) {
    let case = Setup::new(pool).await;
    let store = &case.store;
    for (id, site, desk) in [
        ("PAR-1", "North", "Indigo"),
        ("PAR-2", "North", "Coral"),
        ("PAR-3", "East", "Jade"),
    ] {
        store
            .publish_knowledge(
                &case.admin,
                case.collection,
                0,
                edition(
                    id,
                    "Parcel routing",
                    "Morning",
                    &format!("Site: {site}\nGate: {desk}"),
                ),
            )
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
    let scope = store
        .hybrid_scope(&case.admin, case.collection, None, false)
        .await
        .unwrap();
    let id = |name: &str| {
        batch
            .iter()
            .find(|h| h.external_id == name && h.locator == "Morning")
            .unwrap()
            .citation_id
    };
    let [first, conflict, unrelated] = ["PAR-1", "PAR-2", "PAR-3"].map(id);

    // The first two records are a current, one-field dispute. The unrelated
    // third record must not be allowed to separate the two sides.
    assert_eq!(
        store
            .order_hybrid_results(
                &scope,
                &[first, unrelated, conflict],
                "Parcel routing gate",
                2,
            )
            .await
            .unwrap(),
        [first, conflict]
    );

    // A different field does not justify the swap, and an exact ID keeps its
    // named source in place even though the pair has a changed Gate field.
    assert_eq!(
        store
            .order_hybrid_results(
                &scope,
                &[first, unrelated, conflict],
                "Parcel routing campus",
                2,
            )
            .await
            .unwrap(),
        [first, unrelated]
    );
    assert_eq!(
        store
            .order_hybrid_results(&scope, &[unrelated, first, conflict], "PAR-1", 1)
            .await
            .unwrap(),
        [first]
    );
}
