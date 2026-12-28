use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn full_receiver_holds_the_original_request_without_spending_or_replacing_it(
    pool: sqlx::PgPool,
) {
    let c = Case::new(pool, true).await;
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    let id = c.accepted().await;
    let ready = c.store.handoff_review(&c.sender, id).await.unwrap();
    assert_eq!(ready["can_resume"], true);
    let busy = c
        .store
        .submit(
            &c.admin,
            c.destination,
            "Private interrupt",
            json!({}),
            "busy",
        )
        .await
        .unwrap();
    let review = c.store.handoff_review(&c.sender, id).await.unwrap();
    assert_eq!(review["status"], "accepted");
    assert_eq!(review["available"], false);
    assert_eq!(review["can_resume"], false);
    assert!(!review.to_string().contains("Private interrupt"));
    assert!(review.get("open_tasks").is_none());
    assert!(c.store.resume_handoff(&c.sender, id).await.is_err());
    assert!(c.store.delegation(&c.recipient, id).await.unwrap()["child_id"].is_null());
    c.store
        .cancel(&c.admin, busy.id, busy.revision)
        .await
        .unwrap();
    let reopened = Store::from_pool(c.store.postgres().clone()).await.unwrap();
    assert_eq!(
        reopened.handoff_review(&c.sender, id).await.unwrap()["can_resume"],
        true
    );
    reopened.resume_handoff(&c.sender, id).await.unwrap();
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    let child = c.child(id).await;
    assert_eq!(c.step().await, Step::AwaitingApproval { task_id: child });
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 0);
    assert_eq!(
        c.store
            .detail(&c.sender, c.task)
            .await
            .unwrap()
            .task
            .revision,
        1
    );
    assert_eq!(
        c.store.commitments(&c.sender).await.unwrap()[0].seat_id,
        c.source
    );
    assert!(c.store.commitments(&c.recipient).await.unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_slot_taken_during_planning_can_be_retried_only_for_the_selected_offer(
    pool: sqlx::PgPool,
) {
    let c = Case::new(pool, true).await;
    let id = c.accepted().await;
    c.site.wait_for_capacity.store(1, Ordering::SeqCst);
    let interruption = async {
        tokio::time::timeout(
            std::time::Duration::from_secs(12),
            c.site.planning.notified(),
        )
        .await
        .unwrap();
        let task = c
            .store
            .submit(
                &c.admin,
                c.destination,
                "Private interrupt",
                json!({}),
                "during-model",
            )
            .await
            .unwrap();
        c.site.respond.notify_one();
        task
    };
    let (step, busy) = tokio::join!(c.step(), interruption);
    assert_eq!(step, Step::Held { task_id: c.task });
    assert!(c.store.delegation(&c.recipient, id).await.unwrap()["child_id"].is_null());
    assert!(c.store.resume_handoff(&c.sender, id).await.is_err());
    c.store
        .cancel(&c.admin, busy.id, busy.revision)
        .await
        .unwrap();
    let desk = c.store.handoff_review(&c.sender, id).await.unwrap();
    assert_eq!(desk["can_resume"], true);
    assert!(c.store.resume_handoff(&c.recipient, id).await.is_err());
    c.store.resume_handoff(&c.sender, id).await.unwrap();
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    let child = c.child(id).await;
    assert_eq!(c.step().await, Step::AwaitingApproval { task_id: child });
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_replacement_agreement_cannot_resume_an_interrupted_selection(pool: sqlx::PgPool) {
    let c = Case::new(pool, false).await;
    let selected = c.accepted().await;
    let lease = c.store.claim_live().await.unwrap().unwrap();
    c.store
        .hold_unspent_handoff(&lease, selected)
        .await
        .unwrap();
    assert_eq!(
        c.store.handoff_review(&c.sender, selected).await.unwrap()["can_resume"],
        true
    );
    c.store
        .revoke_peer_delegation(&c.sender, selected)
        .await
        .unwrap();
    let replacement = c.accepted().await;
    assert_eq!(
        c.store
            .handoff_review(&c.sender, replacement)
            .await
            .unwrap()["can_resume"],
        false
    );
    for id in [selected, replacement] {
        assert!(c.store.resume_handoff(&c.sender, id).await.is_err());
        assert!(c.store.delegation(&c.recipient, id).await.unwrap()["child_id"].is_null());
    }
    assert_eq!(c.step().await, Step::Idle);
    assert_eq!(c.site.reads.load(Ordering::SeqCst), 0);
}
