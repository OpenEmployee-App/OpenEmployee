use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn two_way_roles_cannot_bounce_an_assignment_back_to_the_original_seat(pool: sqlx::PgPool) {
    let c = Case::with_roles(pool.clone(), false, true).await;
    let original = c.offer();
    let view = c
        .store
        .offer_delegation(&c.sender, c.task, original.clone())
        .await
        .unwrap();
    assert_eq!(
        c.store
            .offer_delegation(&c.sender, c.task, original.clone())
            .await
            .unwrap(),
        view
    );
    assert!(matches!(
        c.store.offer_delegation(&c.sender, c.task, c.offer()).await,
        Err(Error::Conflict(_))
    ));
    c.store
        .accept_delegation(&c.recipient, original.id, c.terms(&view))
        .await
        .unwrap();
    let lease = c.store.claim_live().await.unwrap().unwrap();
    let child = c.store.delegate_peer(&lease, original.id).await.unwrap();
    let due = Utc::now() + Duration::hours(2);
    let promise = c
        .store
        .create_commitment(&c.recipient, child, "Local check", due)
        .await
        .unwrap();
    let reverse = Offer {
        destination: c.source,
        commitment_id: promise.id,
        ..c.offer()
    };
    assert!(matches!(
        c.store
            .offer_delegation(&c.recipient, child, reverse.clone())
            .await,
        Err(Error::Denied)
    ));
    // Show that an independent, human-requested task can use the reverse route.
    let other = c
        .store
        .submit(
            &c.admin,
            c.destination,
            "Independent request",
            json!({}),
            "return-control",
        )
        .await
        .unwrap();
    let independent = c
        .store
        .create_commitment(&c.recipient, other.id, "Separate check", due)
        .await
        .unwrap();
    c.store
        .offer_delegation(
            &c.recipient,
            other.id,
            Offer {
                id: Uuid::new_v4(),
                commitment_id: independent.id,
                ..reverse
            },
        )
        .await
        .unwrap();
    let offers: i64 = sqlx::query_scalar("SELECT count(*) FROM peer_delegations WHERE task_id=$1")
        .bind(child)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(offers, 0);
    assert_eq!(c.site.reads.load(Ordering::SeqCst), 0);
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn another_writers_matching_title_cannot_prove_our_delegated_rename(pool: sqlx::PgPool) {
    let c = Case::new(pool.clone(), true).await;
    let id = c.accepted().await;
    let lease = c.store.claim_live().await.unwrap().unwrap();
    let child = c.store.delegate_peer(&lease, id).await.unwrap();
    assert_eq!(c.step().await, Step::AwaitingApproval { task_id: child });
    let review = c
        .store
        .detail(&c.recipient, child)
        .await
        .unwrap()
        .review
        .unwrap();
    c.store
        .approve(&c.recipient, review.id, &review.digest)
        .await
        .unwrap();
    c.site.lost_write.store(2, Ordering::SeqCst);
    let Step::Reconciliation {
        task_id,
        attempt_id,
    } = c.step().await
    else {
        panic!("credited an unacknowledged rename from another writer's title");
    };
    assert_eq!(task_id, child);
    let restarted = Store::from_pool(pool).await.unwrap();
    // A different attempt, no marker, duplicate markers, or no version
    // cannot establish which write produced this exact same title.
    for condition in 2..=5 {
        c.site.lost_write.store(condition, Ordering::SeqCst);
        assert!(
            !c.runtime
                .reconcile(&restarted, &c.recipient, attempt_id, None)
                .await
                .unwrap()
        );
    }
    let permit = restarted
        .prepare_live_reconciliation(&c.recipient, attempt_id)
        .await
        .unwrap();
    assert!(
        restarted
            .confirm_live_reconciliation(
                &c.recipient,
                permit,
                json!({"key":"ENG-7","fields":{"summary":"Review ready"}})
            )
            .await
            .is_err()
    );
    assert!(
        restarted
            .detail(&c.recipient, child)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
    assert!(
        restarted
            .fulfill_commitment(&c.sender, c.promise, 1)
            .await
            .is_err()
    );
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 1);
    assert_eq!(c.site.calls.load(Ordering::SeqCst), 0);
}
