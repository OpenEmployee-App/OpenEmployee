use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn masked_decisions_reach_both_receivers_without_private_content(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let (kept, deny) = f.blocked("deny").await;
    let (withdrawn, retract) = f.blocked("withdraw").await;
    let (accepted, release) = f.blocked("accept").await;
    let before: i64 = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();

    f.call(
        &f.token,
        &format!("quarantine/{deny}/decision"),
        Some(json!({"action":"keep_blocked"})),
        StatusCode::NO_CONTENT,
    )
    .await;
    f.offer(&retract).await;
    let withdrawn_proof = f.preview(&retract).await;
    f.call(
        &f.token,
        &format!("quarantine/{retract}/withdraw"),
        Some(json!({})),
        StatusCode::NO_CONTENT,
    )
    .await;
    f.call(
        &f.author,
        &format!("quarantine/{retract}/accept"),
        Some(withdrawn_proof),
        STALE,
    )
    .await;

    f.offer(&release).await;
    let proof = f.preview(&release).await;
    let accept = format!("quarantine/{release}/accept");
    f.call(&f.other, &accept, Some(proof.clone()), MISSING)
        .await;
    f.call(
        &f.author,
        &accept,
        Some(proof.clone()),
        StatusCode::NO_CONTENT,
    )
    .await;
    f.call(&f.author, &accept, Some(proof), STALE).await;

    let reviewer = f.admin.id();
    let requester = f.employee.id();
    assert_ne!(reviewer, requester);
    // The revision belongs to the requester, never the reviewer. Neither
    // a replay nor another employee's request may produce a second receipt.
    let expected = [
        (kept, reviewer, "quarantine.kept_blocked"),
        (withdrawn, reviewer, "quarantine.mask_offered"),
        (withdrawn, requester, "quarantine.mask_previewed"),
        (withdrawn, reviewer, "quarantine.mask_withdrawn"),
        (accepted, reviewer, "quarantine.mask_offered"),
        (accepted, requester, "quarantine.mask_previewed"),
        (accepted, requester, "task.revised"),
        (accepted, requester, "quarantine.mask_accepted"),
    ];
    crate::delivery::tests::check_review_receipts(&pool, before, &expected).await;
    let linked_task: Uuid = sqlx::query_scalar(
        "SELECT c.task_id FROM history h JOIN oe_content_cases c ON h.detail->>'case'=c.id::text
         WHERE h.event='quarantine.mask_withdrawn' AND h.task_id IS NULL AND h.seq>$1",
    )
    .bind(before)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(linked_task, withdrawn);
}
