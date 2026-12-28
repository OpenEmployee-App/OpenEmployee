use super::*;

async fn approved_child(c: &Case) -> (Uuid, Uuid) {
    let id = c.accepted().await;
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    let child = c.child(id).await;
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
    (id, child)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_inflight_promise_edit_fences_offer_creation_but_rollback_allows_retry(
    pool: sqlx::PgPool,
) {
    let c = Case::new(pool.clone(), false).await;
    let offer = c.offer();
    let mut changing = pool.begin().await.unwrap();
    sqlx::query("UPDATE commitments SET due_at=clock_timestamp()+interval '5 minutes' WHERE id=$1")
        .bind(c.promise)
        .execute(&mut *changing)
        .await
        .unwrap();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        c.store.offer_delegation(&c.sender, c.task, offer.clone()),
    )
    .await
    .unwrap();
    assert!(matches!(result, Err(Error::Conflict(_))));
    changing.rollback().await.unwrap();
    let ready = c
        .store
        .offer_delegation(&c.sender, c.task, offer)
        .await
        .unwrap();
    assert_eq!(ready["status"], "offered");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn restoring_a_deadline_cannot_restart_an_interrupted_approval(pool: sqlx::PgPool) {
    let c = Case::new(pool.clone(), true).await;
    let (id, child) = approved_child(&c).await;
    for minutes in [-90, 90] {
        sqlx::query("UPDATE commitments SET due_at=due_at+make_interval(mins=>$2),revision=revision+1 WHERE id=$1")
            .bind(c.promise).bind(minutes).execute(&pool).await.unwrap();
    }
    let restarted = Store::from_pool(pool).await.unwrap();
    let step = c.runtime.step(&restarted, None).await.unwrap();
    assert_eq!(
        c.site.writes.load(Ordering::SeqCst),
        0,
        "the restored deadline revived an old approval"
    );
    assert_eq!(step, Step::Held { task_id: child });
    assert_eq!(c.site.reads.load(Ordering::SeqCst), 0);
    assert_eq!(
        restarted.handoff_review(&c.recipient, id).await.unwrap()["status"],
        "expired"
    );
    let promise = restarted.commitments(&c.sender).await.unwrap().remove(0);
    assert_eq!(promise.seat_id, c.source);
    assert_eq!(promise.state, "planned");
    assert!(
        restarted
            .fulfill_commitment(&c.sender, c.promise, promise.revision)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_revised_promise_needs_new_terms_even_if_the_offer_still_fits(pool: sqlx::PgPool) {
    let c = Case::new(pool.clone(), true).await;
    let offer = c.offer();
    let id = offer.id;
    let view = c
        .store
        .offer_delegation(&c.sender, c.task, offer)
        .await
        .unwrap();
    sqlx::query("UPDATE commitments SET due_at=due_at-interval '15 minutes',revision=revision+1 WHERE id=$1")
        .bind(c.promise).execute(&pool).await.unwrap();
    assert!(
        c.store
            .accept_delegation(&c.recipient, id, c.terms(&view))
            .await
            .is_err()
    );
    assert_eq!(
        c.store.handoff_review(&c.recipient, id).await.unwrap()["can_accept"],
        false
    );
    c.store.revoke_peer_delegation(&c.sender, id).await.unwrap();
    let replacement = c.accepted().await;
    sqlx::query(
        "UPDATE commitments SET outcome='A different private job',revision=revision+1 WHERE id=$1",
    )
    .bind(c.promise)
    .execute(&pool)
    .await
    .unwrap();
    let lease = c.store.claim_live().await.unwrap().unwrap();
    assert!(c.store.delegate_peer(&lease, replacement).await.is_err());
    let status = c
        .store
        .handoff_review(&c.recipient, replacement)
        .await
        .unwrap();
    assert_eq!(status["status"], "expired");
    assert!(!status.to_string().contains("private job"));
    assert!(status["child"].is_null());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn communicating_the_same_promise_keeps_the_exact_approved_action(pool: sqlx::PgPool) {
    let c = Case::new(pool.clone(), true).await;
    let (id, child) = approved_child(&c).await;
    sqlx::query("UPDATE commitments SET state='communicated',revision=revision+1 WHERE id=$1")
        .bind(c.promise)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(c.step().await,Step::Verified{task_id,..} if task_id==child));
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 1);
    assert_eq!(c.step().await, Step::OutcomeReview { task_id: child });
    let revision = c
        .store
        .detail(&c.recipient, child)
        .await
        .unwrap()
        .task
        .revision;
    c.store
        .verify_outcome(&c.recipient, child, revision, None)
        .await
        .unwrap();
    assert_eq!(
        c.store.handoff_review(&c.sender, id).await.unwrap()["status"],
        "reviewed"
    );
    let promise = c.store.commitments(&c.sender).await.unwrap().remove(0);
    assert_eq!(promise.state, "communicated");
    assert_eq!(promise.seat_id, c.source);
    assert!(
        c.store
            .fulfill_commitment(&c.sender, c.promise, promise.revision)
            .await
            .is_err()
    );
}
