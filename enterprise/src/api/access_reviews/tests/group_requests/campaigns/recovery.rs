use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn older_grant_ledgers_upgrade_in_place_without_reserving_a_route_twice(pool: PgPool) {
    let g = Group::new(pool.clone()).await;
    let pending = g.open(g.seat).await;
    // Recreate the original pre-campaign view's output order on existing data.
    sqlx::raw_sql(
        "DROP VIEW oe_group_review_state;
         ALTER TABLE oe_group_request_reviews DROP COLUMN campaign_id,
          DROP COLUMN starts_at,DROP COLUMN remind_at,DROP COLUMN route_revision;
         CREATE VIEW oe_group_review_state AS SELECT a.*,o.name AS owner,r.name AS reviewer,
          'pending'::text AS status FROM oe_group_request_reviews a
          JOIN principals o ON o.id=a.owner_id JOIN principals r ON r.id=a.reviewer_id;",
    )
    .execute(&pool)
    .await
    .unwrap();
    install(&pool).await.unwrap();
    install(&pool).await.unwrap();
    g.launch(g.batch().await, STALE).await;
    assert_eq!(g.f.mine().await[0]["id"], pending);
    g.decide(&pending, "keep", SAVED).await;
    let mut input = g.batch().await;
    input["start_minutes"] = json!(45);
    let campaign = g.launch(input, CREATED).await;
    install(&pool).await.unwrap();
    let first = item(&campaign["items"], g.seat)["id"].as_str().unwrap();
    g.f.call(
        &g.f.token,
        &format!("{PATH}/{first}/withdraw"),
        Some(json!({"reference":"PRIVATE-stop"})),
        SAVED,
    )
    .await;
    let id = campaign["id"].as_str().unwrap();
    let items = g.series(id).await;
    assert_eq!(item(&items, g.seat)["status"], "withdrawn");
    assert_eq!(item(&items, g.second)["status"], "scheduled");
    g.stop(id, SAVED).await;
    assert_eq!(item(&g.series(id).await, g.second)["status"], "withdrawn");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn stale_membership_on_one_group_never_moves_to_an_independent_grant(pool: PgPool) {
    let g = Group::new(pool.clone()).await;
    let mut input = g.batch().await;
    let other = Uuid::new_v4();
    let mut update = g.update(0, false);
    update.label = "External coverage".into();
    update.requester_seats = [g.second].into();
    g.f.store
        .set_local_group(&g.f.admin, other, update)
        .await
        .unwrap();
    input["grants"][1]["group_id"] = json!(other);
    let record = g.launch(input, CREATED).await;
    let id = record["id"].as_str().unwrap();
    g.edit(1, true).await;
    g.edit(2, false).await;
    let rows = g.series(id).await;
    assert_eq!(item(&rows, g.seat)["status"], "stale");
    assert_eq!(item(&rows, g.second)["status"], "pending");
    g.decide(item(&rows, g.seat)["id"].as_str().unwrap(), "remove", STALE)
        .await;
    g.stop(id, SAVED).await;
    let after = g.series(id).await;
    assert_eq!(item(&after, g.seat)["status"], "stale");
    assert_eq!(item(&after, g.second)["status"], "withdrawn");
    assert_eq!(after.as_array().unwrap().len(), 2);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_campaign_withdrawal_cannot_outlive_its_shortest_pending_deadline(pool: PgPool) {
    let g = Group::new(pool.clone()).await;
    let record = g.launch(g.batch().await, CREATED).await;
    let id = record["id"].as_str().unwrap();
    sqlx::raw_sql(
        "CREATE FUNCTION delayed_withdrawal() RETURNS trigger LANGUAGE plpgsql AS $$
         DECLARE cutoff timestamptz;
         BEGIN
             SELECT min(deadline) INTO cutoff FROM oe_group_request_reviews WHERE outcome='withdrawn';
             IF cutoff<=clock_timestamp() THEN RAISE EXCEPTION 'late before projection'; END IF;
             PERFORM pg_sleep(extract(epoch FROM cutoff-clock_timestamp())+0.01);
             RETURN NEW;
         END $$;
         CREATE TRIGGER delay_withdrawal BEFORE INSERT ON oe_audit_evidence
         FOR EACH ROW WHEN (NEW.event='access_review.group_campaign_withdrawn')
         EXECUTE FUNCTION delayed_withdrawal()"
    ).execute(&pool).await.unwrap();
    sqlx::query("UPDATE oe_group_request_reviews SET deadline=clock_timestamp()+interval '3 seconds' WHERE seat_id=$1")
        .bind(g.seat).execute(&pool).await.unwrap();
    g.stop(id, STALE).await;
    let rows = g.series(id).await;
    assert_eq!(item(&rows, g.seat)["status"], "expired");
    assert_eq!(item(&rows, g.second)["status"], "pending");
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM history WHERE event='access_review.group_campaign_withdrawn'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
    g.decide(
        item(&rows, g.second)["id"].as_str().unwrap(),
        "remove",
        SAVED,
    )
    .await;
    assert_eq!(item(&g.series(id).await, g.seat), item(&rows, g.seat));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn receivers_distinguish_withdrawal_and_stale_campaign_attempts_without_rosters(
    pool: PgPool,
) {
    let g = Group::new(pool.clone()).await;
    let input = g.batch().await;
    let before = sqlx::query_scalar::<_, i64>("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    let record = g.launch(input.clone(), CREATED).await;
    let id = record["id"].as_str().unwrap();
    g.launch(input, STALE).await;
    g.decide(
        item(&record["items"], g.seat)["id"].as_str().unwrap(),
        "keep",
        SAVED,
    )
    .await;
    g.stop(id, SAVED).await;
    g.stop(id, STALE).await;
    let owner = g.f.admin.id();
    let expected = [
        (owner, "access_review.group_campaign_opened"),
        (owner, "access_review.group_campaign_open_denied"),
        (g.f.reviewer, "access_review.group_kept"),
        (owner, "access_review.group_campaign_withdrawn"),
        (owner, "access_review.group_campaign_withdraw_denied"),
    ];
    crate::delivery::tests::check_access_receipts(
        &pool,
        before,
        &expected,
        "access_review.group_campaign_open_denied",
    )
    .await;
    let rows = g.series(id).await;
    assert_eq!(item(&rows, g.seat)["status"], "kept");
    assert_eq!(item(&rows, g.second)["status"], "withdrawn");
}
