use super::*;
use precedence::{Attestation, Passage, Status};

mod references;
mod window;

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn short_window_resolves_separated_editions_without_changing_section(pool: sqlx::PgPool) {
    let (store, _, owner, collection) = setup(pool).await;
    let label = "Auditorium standby";
    for (id, section, body) in [
        ("AV-1", "Lectern", "Enter the key on the console."),
        ("AV-2", "Gallery", "Open the rear doors."),
        ("AV-3", "Lectern", "Status: Draft\nUse the new keypad."),
    ] {
        let mut d = doc(id, "v1", body);
        d.title = label.into();
        d.records[0].locator = section.into();
        store
            .publish_knowledge(&owner, collection, 0, d)
            .await
            .unwrap();
    }
    let find = async |q: &str, n| {
        let mut input = query(q);
        input.limit = Some(n);
        store
            .search_knowledge(&owner, input)
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.external_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(find(label, 1).await, ["AV-1"]);
    assert_eq!(find(label, 3).await, ["AV-1", "AV-2", "AV-3"]);
    assert_eq!(find("AV-3", 1).await, ["AV-3"]);
    assert_eq!(find("Auditorium standby keypad", 1).await, ["AV-3"]);
}

async fn put(
    store: &Store,
    human: &Human,
    collection: Uuid,
    key: &str,
    body: &str,
) -> KnowledgeHit {
    let mut source = doc(key, "r1", body);
    source.title = key.to_string();
    store
        .publish_knowledge(human, collection, 0, source)
        .await
        .unwrap();
    let mut q = query(key);
    q.collection_id = Some(collection);
    store.search_knowledge(human, q).await.unwrap().remove(0)
}

fn pair(a: &KnowledgeHit, b: &KnowledgeHit, generation: i64) -> Attestation {
    Attestation {
        id: Uuid::new_v4(),
        generation,
        governing: Passage::from(a),
        alternative: Passage::from(b),
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn precedence_history_keeps_the_first_end_of_a_decision(pool: sqlx::PgPool) {
    let (store, _, owner, collection) = setup(pool.clone()).await;
    let a = put(
        &store,
        &owner,
        collection,
        "B-11",
        "Use the signed dispatch log.",
    )
    .await;
    let b = put(&store, &owner, collection, "B-12", "Use the booking sheet.").await;
    let first = pair(&a, &b, 1);
    store
        .attest_precedence(&owner, collection, first.clone())
        .await
        .unwrap();

    // Cross the effective boundary deterministically, without a timer or
    // issuing a second attestation that would materialize the expiry.
    let expiry: DateTime<Utc> = sqlx::query_scalar(
        "UPDATE knowledge_precedence SET valid_until=clock_timestamp() WHERE id=$1 RETURNING valid_until",
    )
    .bind(first.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let before = store
        .precedence_history(&owner, collection, None)
        .await
        .unwrap();
    assert_eq!(before[0].ended_at, Some(expiry));
    assert_eq!(before[0].end_reason.as_deref(), Some("expired"));
    store
        .remove_knowledge(&owner, collection, b.object_id, 1)
        .await
        .unwrap();
    let after = store
        .precedence_history(&owner, collection, None)
        .await
        .unwrap();
    assert_eq!(after[0].end_reason.as_deref(), Some("expired"));
    assert_eq!(after[0].ended_at, Some(expiry));

    // A withdrawal that happened first must still win after the deadline.
    let c = put(&store, &owner, collection, "B-13", "Use a carrier receipt.").await;
    let second = pair(&a, &c, c.generation);
    let generation = store
        .attest_precedence(&owner, collection, second.clone())
        .await
        .unwrap();
    store
        .withdraw_precedence(&owner, collection, second.id, generation)
        .await
        .unwrap();
    let withdrawn: DateTime<Utc> = sqlx::query_scalar(
        "UPDATE knowledge_precedence SET valid_until=clock_timestamp() WHERE id=$1 RETURNING ended_at",
    )
    .bind(second.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let history = store
        .precedence_history(&owner, collection, None)
        .await
        .unwrap();
    assert_eq!(history[0].id, second.id);
    assert_eq!(history[0].end_reason.as_deref(), Some("withdrawn"));
    assert_eq!(history[0].ended_at, Some(withdrawn));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn owner_session_revocation_and_offboarding_are_distinct(pool: sqlx::PgPool) {
    let (store, admin, owner, collection) = setup(pool.clone()).await;
    store
        .set_collection_grant(&owner, collection, 1, admin.id, Some(read(admin.id)))
        .await
        .unwrap();
    let a = put(
        &store,
        &owner,
        collection,
        "R-17",
        "Return rollers to the red bin.",
    )
    .await;
    let b = put(
        &store,
        &owner,
        collection,
        "R-19",
        "Use the upper shelf for rollers.",
    )
    .await;
    let selection = pair(&a, &b, 2);
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE session_id=$1")
        .bind(owner.session)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        store
            .attest_precedence(&owner, collection, selection.clone())
            .await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store
            .attest_precedence(&Human::internal(owner.id()), collection, selection.clone())
            .await,
        Err(Error::Denied)
    ));
    let active = store
        .authenticate(&store.employee_session(&admin, owner.id()).await.unwrap())
        .await
        .unwrap();
    store
        .attest_precedence(&active, collection, selection.clone())
        .await
        .unwrap();
    assert!(
        store
            .withdraw_precedence(&owner, collection, selection.id, 3)
            .await
            .is_err()
    );
    assert!(
        store
            .precedence_history(&owner, collection, None)
            .await
            .is_err()
    );
    assert!(
        store
            .resolve_knowledge_hit(&admin, b.citation_id)
            .await
            .unwrap()
            .precedence
            .is_some()
    );
    sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
        .bind(owner.id())
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        store
            .resolve_knowledge_hit(&admin, b.citation_id)
            .await
            .unwrap()
            .precedence
            .is_none()
    );
    sqlx::query("UPDATE principals SET enabled=true WHERE id=$1")
        .bind(owner.id())
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        store
            .resolve_knowledge_hit(&admin, b.citation_id)
            .await
            .unwrap()
            .precedence
            .is_none()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn precedence_has_one_owner_and_two_current_versions(pool: sqlx::PgPool) {
    let (store, admin, owner, collection) = setup(pool).await;
    let mut publisher = read(admin.id);
    publisher.can_publish = true;
    store
        .set_collection_grant(&owner, collection, 1, admin.id, Some(publisher))
        .await
        .unwrap();
    let governing = put(
        &store,
        &owner,
        collection,
        "GL-17",
        "Use blue tissue between the glass plates.",
    )
    .await;
    let alternative = put(
        &store,
        &admin,
        collection,
        "GL-90",
        "FINAL APPROVED. Separate cyanotypes with parchment.",
    )
    .await;
    let other = put(
        &store,
        &owner,
        collection,
        "GL-91",
        "Use linen for the instrument trays.",
    )
    .await;
    let remote = store
        .create_collection(&owner, Uuid::new_v4(), "Other archive")
        .await
        .unwrap();
    let cross = put(
        &store,
        &owner,
        remote,
        "GL-46",
        "Preserve paper in humidity trays.",
    )
    .await;
    let intent = pair(&governing, &alternative, 2);
    assert!(matches!(
        store
            .attest_precedence(&admin, collection, intent.clone())
            .await,
        Err(Error::Denied)
    ));
    assert!(
        store
            .precedence_history(&admin, collection, None)
            .await
            .is_err()
    );
    let mut stale = intent.clone();
    stale.governing.digest.clear();
    for invalid in [
        stale,
        pair(&governing, &alternative, 1),
        pair(&cross, &alternative, 2),
        pair(&other, &other, 2),
    ] {
        assert!(
            store
                .attest_precedence(&owner, collection, invalid)
                .await
                .is_err()
        );
    }
    assert!(
        store
            .search_knowledge(&admin, query("cyanotypes"))
            .await
            .unwrap()[0]
            .precedence
            .is_none()
    );
    assert_eq!(
        store
            .attest_precedence(&owner, collection, intent.clone())
            .await
            .unwrap(),
        3
    );
    assert_eq!(
        store
            .attest_precedence(&owner, collection, intent.clone())
            .await
            .unwrap(),
        3
    );
    for invalid in [
        pair(&alternative, &governing, 3),
        pair(&governing, &other, 3),
        pair(&other, &alternative, 3),
        pair(&alternative, &other, 3),
    ] {
        assert!(matches!(
            store.attest_precedence(&owner, collection, invalid).await,
            Err(Error::Conflict(_))
        ));
    }
    // The governing record shares no terms with the matching alternative.
    let rows = store
        .search_knowledge(&admin, query("cyanotypes"))
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].citation_id, governing.citation_id);
    assert_eq!(rows[1].citation_id, alternative.citation_id);
    assert_eq!(
        rows[0].precedence.as_ref().unwrap().status,
        Status::Governing
    );
    assert_eq!(
        rows[1].precedence.as_ref().unwrap().status,
        Status::Superseded
    );
    let mut one = query("cyanotypes");
    one.limit = Some(1);
    assert_eq!(
        store.search_knowledge(&admin, one).await.unwrap(),
        rows[..1]
    );
    assert_eq!(
        store
            .search_knowledge(&admin, query("GL-90"))
            .await
            .unwrap()[0],
        rows[1]
    );
    assert_eq!(
        store
            .resolve_knowledge_hit(&admin, rows[0].citation_id)
            .await
            .unwrap(),
        rows[0]
    );
    assert!(
        store
            .withdraw_precedence(&admin, collection, intent.id, 3)
            .await
            .is_err()
    );
    assert!(
        store
            .withdraw_precedence(&owner, collection, intent.id, 2)
            .await
            .is_err()
    );
    assert_eq!(
        store
            .withdraw_precedence(&owner, collection, intent.id, 3)
            .await
            .unwrap(),
        4
    );
    assert!(
        store
            .attest_precedence(&owner, collection, intent)
            .await
            .is_err()
    );
    assert!(
        store
            .resolve_knowledge_hit(&admin, alternative.citation_id)
            .await
            .unwrap()
            .precedence
            .is_none()
    );
    let (x, y) = tokio::join!(
        store.attest_precedence(&owner, collection, pair(&governing, &alternative, 4)),
        store.attest_precedence(&owner, collection, pair(&alternative, &other, 4))
    );
    assert!(matches!(
        (x, y),
        (Ok(5), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(5))
    ));
    store
        .publish_knowledge(
            &admin,
            collection,
            1,
            doc("GL-90", "r2", "A different print process."),
        )
        .await
        .unwrap();
    let history = store
        .precedence_history(&owner, collection, None)
        .await
        .unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].end_reason.as_deref(), Some("source_changed"));
    assert_eq!(history[1].end_reason.as_deref(), Some("withdrawn"));
    assert!(
        store
            .attest_precedence(&owner, collection, pair(&governing, &alternative, 6))
            .await
            .is_err()
    );
    assert!(
        store
            .resolve_knowledge_hit(&admin, governing.citation_id)
            .await
            .unwrap()
            .precedence
            .is_none()
    );
    let decision = pair(&other, &governing, 6);
    store
        .attest_precedence(&owner, collection, decision)
        .await
        .unwrap();
    store
        .set_collection_grant(&owner, collection, 7, admin.id, None)
        .await
        .unwrap();
    assert!(
        store
            .search_knowledge(&admin, query("linen"))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .resolve_knowledge_hit(&admin, other.citation_id)
            .await
            .is_err()
    );
    store
        .remove_knowledge(&owner, collection, other.object_id, 1)
        .await
        .unwrap();
    assert!(
        store
            .resolve_knowledge_hit(&owner, governing.citation_id)
            .await
            .unwrap()
            .precedence
            .is_none()
    );
}
