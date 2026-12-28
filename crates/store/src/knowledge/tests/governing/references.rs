use super::*;

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_procedure_label_does_not_override_access_dates_or_competing_manuals(pool: sqlx::PgPool) {
    let (store, reader, owner, collection) = setup(pool).await;
    let name = "Equipment returns";
    let request = "Check procedure “Equipment returns”, section “Loans”.";
    let make = |id: &str| {
        let mut d = doc(id, "r1", "Leave keys in the locker.");
        d.title = name.into();
        d.records[0].locator = "Loans".into();
        d
    };
    let lookup = async |text: &str| {
        let mut tx = store.postgres().begin().await.unwrap();
        crate::knowledge::references::section(&mut tx, reader.id(), text, None, None)
            .await
            .unwrap()
    };
    let public = store
        .create_collection(&reader, Uuid::new_v4(), "Local")
        .await
        .unwrap();
    let mut bulletin = make("Bulletin");
    bulletin.authority = KnowledgeUse::Reference;
    bulletin.records[0].text = "Official procedure. Use the side door.".into();
    store
        .publish_knowledge(&reader, public, 0, bulletin)
        .await
        .unwrap();
    for (id, offset) in [("future", 3), ("past", -5)] {
        let mut row = make(id);
        row.effective_from = Some(Utc::now() + Duration::days(offset));
        row.effective_until = Some(Utc::now() + Duration::days(offset + 1));
        store
            .publish_knowledge(&reader, public, 0, row)
            .await
            .unwrap();
    }
    let private = store
        .publish_knowledge(&owner, collection, 0, make("internal"))
        .await
        .unwrap();
    assert!(lookup(request).await.is_none());
    let epoch = store
        .set_collection_grant(&owner, collection, 1, reader.id(), Some(read(reader.id())))
        .await
        .unwrap();
    assert_eq!(lookup(request).await.unwrap().object_id, private.object_id);
    for q in [
        "Check “Equipment returns”",
        "Check procedure “Equipment returns” for “Night”",
        "Check procedure “Loans” in “Equipment returns”",
        "Compare procedure “Equipment returns” and procedure “Loans”",
    ] {
        assert!(lookup(q).await.is_none(), "{q}");
    }
    let visible = store
        .publish_knowledge(&reader, public, 0, make("visible"))
        .await
        .unwrap();
    assert!(lookup(request).await.is_none());
    store
        .set_collection_grant(&owner, collection, epoch, reader.id(), None)
        .await
        .unwrap();
    assert_eq!(lookup(request).await.unwrap().object_id, visible.object_id);
    let direct = put(&store, &reader, public, request, "Exact upstream ID.").await;
    assert!(lookup(request).await.is_none());
    assert_eq!(
        store
            .search_knowledge(&reader, query(request))
            .await
            .unwrap()[0]
            .citation_id,
        direct.citation_id
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn quoted_names_require_one_visible_manual_and_a_matching_section(pool: sqlx::PgPool) {
    let (store, reader, owner, collection) = setup(pool).await;
    let public = store
        .create_collection(&reader, Uuid::new_v4(), "Packing")
        .await
        .unwrap();
    let make = |name: &str, number: &str| {
        let mut d = doc(number, "r1", "Do not load on the forklift.");
        d.title = name.to_owned();
        d.records[0].locator = "Dock".into();
        d
    };
    let name = "Cold storage";
    store
        .publish_knowledge(&owner, collection, 0, make(name, "A1"))
        .await
        .unwrap();
    let public_hit = store
        .publish_knowledge(&reader, public, 0, make(name, "B1"))
        .await
        .unwrap();
    let lookup = async |text: &str| {
        let mut tx = store.postgres().begin().await.unwrap();
        crate::knowledge::references::section(&mut tx, reader.id(), text, None, None)
            .await
            .unwrap()
    };
    for request in [
        "Check “Cold storage”",
        "Check \"Cold storage\" at \"Dock\"",
        "«Dock» in «Cold storage»",
    ] {
        assert_eq!(
            lookup(request).await.unwrap().object_id,
            public_hit.object_id
        );
    }
    for request in [
        "Check “Cold storage” at “Front”",
        "Check “Cold storage” and “Dock” or “Drive”",
        "Check “Cold storage",
        "Check \"Cold storage”",
        "Compare “Cold storage” AA-12 and DD-79",
    ] {
        assert!(lookup(request).await.is_none(), "{request}");
    }
    let request = "Check “Cold storage”";
    let epoch = store
        .set_collection_grant(&owner, collection, 1, reader.id(), Some(read(reader.id())))
        .await
        .unwrap();
    assert!(lookup(request).await.is_none());
    store
        .set_collection_grant(&owner, collection, epoch, reader.id(), None)
        .await
        .unwrap();
    assert_eq!(
        lookup(request).await.unwrap().object_id,
        public_hit.object_id
    );
    let direct = put(
        &store,
        &reader,
        public,
        request,
        "Exact request identifier.",
    )
    .await;
    assert!(lookup(request).await.is_none());
    assert_eq!(
        store
            .search_knowledge(&reader, query(request))
            .await
            .unwrap()[0]
            .citation_id,
        direct.citation_id
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn quoted_source_and_section_reach_only_their_own_revision(pool: sqlx::PgPool) {
    let (store, reader, owner, collection) = setup(pool).await;
    let mut generation = store
        .set_collection_grant(&owner, collection, 1, reader.id(), Some(read(reader.id())))
        .await
        .unwrap();
    let prompts = [
        (
            "Transport des décors",
            "Soirée",
            "Où charger selon « Transport des décors », rubrique « Soirée » ?",
        ),
        (
            "搬入要領",
            "夜間",
            "『搬入要領』の「夜間」はどちらの入口ですか？",
        ),
        (
            "نقل المعدات",
            "مساء",
            "ما المدخل في «نقل المعدات» ضمن «مساء»؟",
        ),
        (
            "Freight schedule",
            "Overnight",
            "In “Freight schedule”, what gate does “Overnight” require?",
        ),
    ];
    for (i, (name, section, prompt)) in prompts.into_iter().enumerate() {
        let mut manual = doc(&format!("guide{i}"), "r1", prompt);
        manual.title = name.into();
        manual.records[0].locator = "Other".into();
        manual.records.push(KnowledgeRecord {
            locator: section.into(),
            text: "Gate: six".into(),
        });
        let original = store
            .publish_knowledge(&owner, collection, 0, manual)
            .await
            .unwrap();
        let section_hit = store
            .search_knowledge(&owner, query(&format!("guide{i}")))
            .await
            .unwrap()
            .into_iter()
            .find(|h| h.locator == section)
            .unwrap();
        let amendment = put(
            &store,
            &owner,
            collection,
            &format!("Notice{i}"),
            "Gate: seven",
        )
        .await;
        let note = put(
            &store,
            &owner,
            collection,
            &format!("Cross reference{i}"),
            &format!("{prompt} {prompt}"),
        )
        .await;
        let decision = pair(&amendment, &section_hit, generation);
        generation = store
            .attest_precedence(&owner, collection, decision.clone())
            .await
            .unwrap();
        let first = async || {
            store
                .search_knowledge(
                    &reader,
                    KnowledgeQuery {
                        limit: Some(1),
                        ..query(prompt)
                    },
                )
                .await
                .unwrap()
                .remove(0)
        };
        let result = first().await;
        assert_eq!(result.citation_id, amendment.citation_id, "{prompt}");
        assert_eq!(result.precedence.unwrap().status, Status::Governing);
        generation = store
            .withdraw_precedence(&owner, collection, decision.id, generation)
            .await
            .unwrap();
        let result = first().await;
        assert_eq!(result.citation_id, section_hit.citation_id);
        assert!(result.precedence.is_none());
        store
            .remove_knowledge(&owner, collection, original.object_id, 1)
            .await
            .unwrap();
        assert_eq!(first().await.citation_id, note.citation_id);
    }
}

#[test]
fn multiple_names_dates_and_url_paths_do_not_select_a_winner() {
    use crate::knowledge::references::reference;
    for text in [
        "时间：2026-10-31",
        "Between 2026-06-01 and 2026-08-30",
        "https://example.invalid/「HBR-37」",
        "See archives/HBR-37/details",
        "「HBR-37」と『HBR-38』を比較",
        "Compare HBR-37,HBR-38",
        "Compare \"HBR-37\",\"HBR-38\"",
        "Comparar HBR-37,HBR-38 y HBR-39",
    ] {
        assert_eq!(reference(text), None, "{text}");
    }
    assert_eq!(reference("¿«HBR-37» o «hbr-37»?"), Some("HBR-37"));
    assert_eq!(reference("See HBR-37,"), Some("HBR-37"));
    assert_eq!(reference("See HBR-37,hbr-37"), Some("HBR-37"));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn marked_manual_ids_keep_the_current_decision_across_scripts(pool: sqlx::PgPool) {
    let (store, _, owner, collection) = setup(pool).await;
    let key = "HBR-37";
    let original = put(&store, &owner, collection, key, "Gate: east").await;
    let mut current = doc("Desk notice", "v1", "Gate: west");
    current.effective_from = Some(Utc::now() - Duration::days(30));
    current.effective_until = Some(Utc::now() + Duration::days(30));
    store
        .publish_knowledge(&owner, collection, 0, current)
        .await
        .unwrap();
    let notice = store
        .search_knowledge(&owner, query("Desk notice"))
        .await
        .unwrap()
        .remove(0);
    let prompts = [
        "「HBR-37」の入口はどちらですか？",
        "请核对《HBR-37》的入口。",
        "¿Qué entrada indica «HBR-37»?",
        "أين المدخل حسب «HBR-37»؟",
        "2026-06-03：请核对【HBR-37】。",
    ];
    let comparison = "比较「HBR-37」和「HBR-38」";
    let memo = put(
        &store,
        &owner,
        collection,
        "Intake",
        &format!("{}\n{comparison}", prompts.join("\n")),
    )
    .await;
    let decision = pair(&notice, &original, original.generation);
    let epoch = store
        .attest_precedence(&owner, collection, decision.clone())
        .await
        .unwrap();
    let first = async |text: &str| {
        store
            .search_knowledge(
                &owner,
                KnowledgeQuery {
                    limit: Some(1),
                    ..query(text)
                },
            )
            .await
            .unwrap()
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("no source for {text}"))
    };
    for text in prompts {
        let found = first(text).await;
        assert_eq!(found.citation_id, notice.citation_id, "{text}");
        assert_eq!(found.precedence.unwrap().status, Status::Governing);
    }
    assert_eq!(first(key).await.citation_id, original.citation_id);
    assert_eq!(first(comparison).await.citation_id, memo.citation_id);
    store
        .withdraw_precedence(&owner, collection, decision.id, epoch)
        .await
        .unwrap();
    let restored = first(prompts[0]).await;
    assert_eq!(restored.citation_id, original.citation_id);
    assert!(restored.precedence.is_none());
    for (revision, days) in [(1, 4), (2, -4)] {
        let mut replacement = doc(key, &format!("r{}", revision + 1), "Gate: north");
        let start = Utc::now() + Duration::days(days);
        replacement.effective_from = Some(start);
        replacement.effective_until = Some(start + Duration::days(1));
        store
            .publish_knowledge(&owner, collection, revision, replacement)
            .await
            .unwrap();
        let hit = first(prompts[0]).await;
        assert_eq!(hit.citation_id, memo.citation_id);
        assert!(hit.precedence.is_none());
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn named_questions_do_not_signal_hidden_or_ambiguous_records(pool: sqlx::PgPool) {
    let (store, reader, owner, internal) = setup(pool).await;
    let public = store
        .create_collection(&reader, Uuid::new_v4(), "Public instructions")
        .await
        .unwrap();
    let question = "Where should we unload CRN-74?";
    let key = "CRN-74";
    let note = put(
        &store,
        &reader,
        public,
        "Dispatch",
        "We unload CRN-74 on the terrace.",
    )
    .await;
    let ask = async |text: &str, scope: Option<Uuid>| {
        store
            .search_knowledge(
                &reader,
                KnowledgeQuery {
                    query: text.into(),
                    collection_id: scope,
                    limit: Some(3),
                },
            )
            .await
            .unwrap()
    };
    let initial = ask(question, None).await;
    assert_eq!(initial[0].citation_id, note.citation_id);
    store
        .publish_knowledge(
            &owner,
            internal,
            0,
            doc(key, "1", "Use the orchard entrance."),
        )
        .await
        .unwrap();
    assert_eq!(ask(question, None).await, initial);
    let grant = store
        .set_collection_grant(&owner, internal, 1, reader.id(), Some(read(reader.id())))
        .await
        .unwrap();
    let found = ask(question, None).await;
    assert_eq!(found[0].external_id, key);
    assert_eq!(found[1].citation_id, note.citation_id);
    assert_eq!(ask(question, Some(public)).await, initial);
    assert_eq!(ask("Compare CRN-74 and CRN-75", None).await, initial);
    let mut tx = store.postgres().begin().await.unwrap();
    let scoped = search::ranked(&mut tx, reader.id(), &query(question), Some(vec![public]))
        .await
        .unwrap();
    assert_eq!(scoped, initial);
    tx.commit().await.unwrap();
    store
        .publish_knowledge(&reader, public, 0, doc(key, "1", "Use the orchard gate."))
        .await
        .unwrap();
    assert_eq!(ask(question, None).await[0].citation_id, note.citation_id);
    assert_eq!(
        ask(question, Some(internal)).await[0].citation_id,
        found[0].citation_id
    );
    store
        .set_collection_grant(&owner, internal, grant, reader.id(), None)
        .await
        .unwrap();
    let remaining = ask(question, None).await;
    assert_eq!(remaining[0].external_id, key);
    assert_eq!(remaining[0].collection_id, public);
    assert!(
        store
            .resolve_knowledge_hit(&reader, found[0].citation_id)
            .await
            .is_err()
    );
    let exact = put(&store, &reader, public, question, "Separate direct target").await;
    assert_eq!(ask(question, None).await[0].citation_id, exact.citation_id);
}
