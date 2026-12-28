use super::*;

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn changed_team_needs_current_endpoints_evidence_and_an_owner(pool: sqlx::PgPool) {
    let (store, directory_owner, reviewer, decisions) = setup(pool.clone()).await;
    let directory = store
        .create_collection(&directory_owner, Uuid::new_v4(), "Directory")
        .await
        .unwrap();
    store
        .set_collection_grant(
            &directory_owner,
            directory,
            1,
            reviewer.id,
            Some(read(reviewer.id)),
        )
        .await
        .unwrap();
    let mut writer = read(directory_owner.id);
    writer.can_publish = true;
    store
        .set_collection_grant(&reviewer, decisions, 1, directory_owner.id, Some(writer))
        .await
        .unwrap();
    let mut person = entity(
        publish(&store, &directory_owner, directory, "roster").await,
        "E-21",
    );
    person.kind = EntityKind::Employee;
    person.name = "Original name".into();
    let mut team = entity(publish(&store, &reviewer, decisions, "team").await, "T-71");
    team.kind = EntityKind::Department;
    team.name = "Fulfilment".into();
    team.aliases.clear();
    store
        .save_entity(&directory_owner, directory, person.clone())
        .await
        .unwrap();
    store
        .save_entity(&reviewer, decisions, team.clone())
        .await
        .unwrap();
    let edge = RelationInput {
        id: Uuid::new_v4(),
        expected_revision: 0,
        from: person.id,
        from_revision: 1,
        to: team.id,
        to_revision: 1,
        kind: "works in".into(),
        verified: false,
        citation_id: publish(&store, &reviewer, decisions, "assignment").await,
    };
    store
        .save_relation(&directory_owner, decisions, edge.clone())
        .await
        .unwrap();
    let reviews = async || {
        store
            .relation_reviews(&reviewer, Some(decisions), None)
            .await
            .unwrap()
            .items
    };
    assert_eq!(reviews().await.len(), 1);
    let mut decision = RelationDecision {
        action: ReviewAction::Verify,
        expected_revision: 1,
        from_revision: 1,
        to_revision: 1,
    };
    // Even a publisher who wrote the inference cannot attest the decision.
    assert!(
        store
            .relation_reviews(&directory_owner, None, None)
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert!(
        store
            .review_relation(&directory_owner, decisions, edge.id, decision)
            .await
            .is_err()
    );
    assert_eq!(
        store
            .review_relation(&reviewer, decisions, edge.id, decision)
            .await
            .unwrap(),
        2
    );
    assert!(reviews().await.is_empty());
    assert!(
        store
            .review_relation(&reviewer, decisions, edge.id, decision)
            .await
            .is_err()
    );
    person.expected_revision = 1;
    person.name = "New name".into();
    person.aliases.clear();
    store
        .save_entity(&directory_owner, directory, person.clone())
        .await
        .unwrap();
    let page = reviews().await;
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].from["changed"], true);
    assert_eq!(page[0].from["name"], "New name");
    assert_eq!(page[0].to["changed"], false);
    assert!(
        !serde_json::to_string(&page)
            .unwrap()
            .contains("Original name")
    );
    assert_eq!(
        store
            .organization_neighbors(&reviewer, team.id, None)
            .await
            .unwrap()["relations"],
        json!([])
    );
    decision.expected_revision = 2;
    decision.from_revision = 2;
    team.expected_revision = 1;
    team.name = "Dispatch".into();
    store
        .save_entity(&reviewer, decisions, team.clone())
        .await
        .unwrap();
    assert!(
        store
            .review_relation(&reviewer, decisions, edge.id, decision)
            .await
            .is_err()
    );
    decision.to_revision = 2;
    // The directory belongs to someone else. Its grant can expire while
    // the review's own journal is blocked, after all earlier access checks.
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE history IN SHARE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *gate)
        .await
        .unwrap();
    let expire = async {
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database()
                   AND $1=ANY(pg_blocking_pids(pid)))",
            )
            .bind(pid)
            .fetch_one(&pool)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let expired = sqlx::query(
            "UPDATE knowledge_members SET expires_at=clock_timestamp()
            WHERE collection_id=$1 AND principal_id=$2",
        )
        .bind(directory)
        .bind(reviewer.id)
        .execute(&mut *gate)
        .await
        .unwrap();
        assert_eq!(expired.rows_affected(), 1);
        gate.commit().await.unwrap();
    };
    let (result, ()) = tokio::join!(
        store.review_relation(&reviewer, decisions, edge.id, decision),
        expire
    );
    assert!(
        matches!(result, Err(Error::Denied)),
        "stale team decision: {result:?}"
    );
    let saved: i64 = sqlx::query_scalar("SELECT revision FROM knowledge_relations WHERE id=$1")
        .bind(edge.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(saved, decision.expected_revision);
    store
        .set_collection_grant(&directory_owner, directory, 2, reviewer.id, None)
        .await
        .unwrap();
    assert!(reviews().await.is_empty());
    assert!(
        store
            .review_relation(&reviewer, decisions, edge.id, decision)
            .await
            .is_err()
    );
    decision.action = ReviewAction::Retire;
    assert!(
        store
            .review_relation(&reviewer, decisions, edge.id, decision)
            .await
            .is_err()
    );
    store
        .set_collection_grant(
            &directory_owner,
            directory,
            3,
            reviewer.id,
            Some(read(reviewer.id)),
        )
        .await
        .unwrap();
    assert_eq!(reviews().await.len(), 1);
    store
        .publish_knowledge(
            &reviewer,
            decisions,
            1,
            doc("assignment", "second", "Assignment withdrawn."),
        )
        .await
        .unwrap();
    assert!(reviews().await.is_empty());
    assert!(
        store
            .review_relation(&reviewer, decisions, edge.id, decision)
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn relationship_review_pages_never_reactivate_a_retired_merger(pool: sqlx::PgPool) {
    let (store, _, owner, c) = setup(pool).await;
    let a = entity(publish(&store, &owner, c, "first").await, "C-1");
    let mut b = entity(publish(&store, &owner, c, "second").await, "C-2");
    b.verified = false;
    store.save_entity(&owner, c, a.clone()).await.unwrap();
    store.save_entity(&owner, c, b.clone()).await.unwrap();
    let evidence = publish(&store, &owner, c, "minutes").await;
    for i in 1..=26 {
        store
            .save_relation(
                &owner,
                c,
                RelationInput {
                    id: Uuid::from_u128(i),
                    expected_revision: 0,
                    from: a.id,
                    from_revision: 1,
                    to: b.id,
                    to_revision: 1,
                    kind: "merged into".into(),
                    verified: false,
                    citation_id: evidence,
                },
            )
            .await
            .unwrap();
    }
    let page = store.relation_reviews(&owner, None, None).await.unwrap();
    assert_eq!(page.items.len(), 25);
    let last = store
        .relation_reviews(&owner, Some(c), page.next_before)
        .await
        .unwrap();
    assert!(last.next_before.is_none());
    assert_eq!(last.items.len(), 1);
    let id = last.items[0].id;
    assert_eq!(id, Uuid::from_u128(26));
    let mut decision = RelationDecision {
        action: ReviewAction::Verify,
        expected_revision: 1,
        from_revision: 1,
        to_revision: 1,
    };
    assert!(
        store
            .review_relation(&owner, c, id, decision)
            .await
            .is_err()
    );
    decision.action = ReviewAction::Retire;
    assert_eq!(
        store
            .review_relation(&owner, c, id, decision)
            .await
            .unwrap(),
        2
    );
    assert!(
        store
            .relation_reviews(&owner, None, None)
            .await
            .unwrap()
            .next_before
            .is_none()
    );
    b.verified = true;
    b.expected_revision = 1;
    store.save_entity(&owner, c, b).await.unwrap();
    decision.action = ReviewAction::Verify;
    decision.to_revision = 2;
    decision.expected_revision = 2;
    assert!(
        store
            .review_relation(&owner, c, id, decision)
            .await
            .is_err()
    );
}
