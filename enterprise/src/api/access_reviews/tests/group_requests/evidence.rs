use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn withdrawn_and_replayed_group_reviews_reach_both_receivers_without_the_roster(
    pool: PgPool,
) {
    let g = Group::new(pool.clone()).await;
    let f = &g.f;
    let request = g.request(g.seat).await;
    let open = || f.call(&f.token, PATH, Some(request.clone()), StatusCode::CREATED);
    let before: i64 = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    let first = open().await["id"].as_str().unwrap().to_owned();
    f.call(&f.token, PATH, Some(request.clone()), STALE).await;
    for status in [SAVED, STALE] {
        f.call(
            &f.token,
            &format!("{PATH}/{first}/withdraw"),
            Some(json!({"reference":"PRIVATE-stop"})),
            status,
        )
        .await;
    }
    g.decide(&first, "remove", STALE).await;
    let keep = open().await;
    g.decide(keep["id"].as_str().unwrap(), "keep", SAVED).await;
    let last = open().await;
    let id = last["id"].as_str().unwrap();
    let url = format!("{}{PATH}/{id}/decision", f.page);
    let send = || {
        f.client
            .post(&url)
            .bearer_auth(&f.reader)
            .json(&json!({"decision":"remove","reference":"PRIVATE-removal"}))
            .send()
    };
    let (a, b) = tokio::join!(send(), send());
    let mut codes = [a.unwrap().status().as_u16(), b.unwrap().status().as_u16()];
    codes.sort();
    assert_eq!(codes, [204, 409]);
    let owner = f.admin.id();
    let reviewer = f.reviewer;
    let expected = [
        (owner, "access_review.group_opened"),
        (owner, "access_review.group_open_denied"),
        (owner, "access_review.group_withdrawn"),
        (owner, "access_review.group_withdraw_denied"),
        (reviewer, "access_review.group_decision_denied"),
        (owner, "access_review.group_opened"),
        (reviewer, "access_review.group_kept"),
        (owner, "access_review.group_opened"),
        (reviewer, "access_review.group_removed"),
        (reviewer, "access_review.group_decision_denied"),
    ];
    let rows: Vec<(String, Value)> =
        sqlx::query_as("SELECT event,detail FROM history WHERE seq>$1")
            .bind(before)
            .fetch_all(&pool)
            .await
            .unwrap();
    for (name, detail) in rows {
        assert!(!detail.to_string().contains("PRIVATE"));
        assert!(!detail.to_string().contains(&g.peer.id().to_string()));
        if name.ends_with("_denied") {
            assert_eq!(detail, json!({}));
        }
    }
    crate::delivery::tests::check_access_receipts(
        &pool,
        before,
        &expected,
        "access_review.group_withdraw_denied",
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_delayed_or_failed_group_decision_cannot_remove_the_grant(pool: PgPool) {
    let g = Group::new(pool.clone()).await;
    let f = &g.f;
    let first = g.open(g.seat).await;
    sqlx::query(
        "ALTER TABLE oe_audit_evidence ADD CONSTRAINT no_removal
        CHECK (event<>'access_review.group_removed') NOT VALID",
    )
    .execute(&pool)
    .await
    .unwrap();
    g.decide(&first, "remove", StatusCode::SERVICE_UNAVAILABLE)
        .await;
    assert_eq!(f.mine().await[0]["id"], first);
    sqlx::query("ALTER TABLE oe_audit_evidence DROP CONSTRAINT no_removal")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql(
        "CREATE FUNCTION delayed_group_decision() RETURNS trigger LANGUAGE plpgsql AS $$
         DECLARE cutoff timestamptz;
         BEGIN
             SELECT deadline INTO STRICT cutoff FROM oe_group_request_reviews WHERE outcome='removed';
             IF cutoff<=clock_timestamp() THEN RAISE EXCEPTION 'late before projection'; END IF;
             PERFORM pg_sleep(extract(epoch FROM cutoff-clock_timestamp())+0.01);
             RETURN NEW;
         END $$;
         CREATE TRIGGER delay_group_decision BEFORE INSERT ON oe_audit_evidence
         FOR EACH ROW WHEN (NEW.event='access_review.group_removed')
         EXECUTE FUNCTION delayed_group_decision()"
    ).execute(&pool).await.unwrap();
    sqlx::query(
        "UPDATE oe_group_request_reviews SET deadline=clock_timestamp()+interval '3 seconds'",
    )
    .execute(&pool)
    .await
    .unwrap();
    g.decide(&first, "remove", STALE).await;
    let current = f.call(&f.token, "", None, StatusCode::OK).await;
    assert_eq!(current["items"][0]["status"], "expired");
    assert_eq!(current["items"][0]["evidence"], Value::Null);
    assert_eq!(g.grant(g.seat).await["group_revision"], 1);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS(SELECT FROM history WHERE event='access_review.group_removed')
         AND NOT EXISTS (SELECT FROM oe_audit_evidence WHERE event='access_review.group_removed')
         AND (SELECT count(*) FROM history WHERE event='access_review.group_decision_denied')=1"
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    f.store
        .submit(&f.employee, g.seat, "Still allowed", json!({}), "active")
        .await
        .unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn the_mixed_inbox_has_one_cursor_and_campaign_and_reminder_filters_stay_separate(
    pool: PgPool,
) {
    let g = Group::new(pool.clone()).await;
    let f = &g.f;
    let direct = f.open(1).await;
    let first = g.open(g.seat).await;
    let next = g.open(g.second).await;
    let items = f.mine().await;
    assert_eq!(items[0]["id"], next);
    assert_eq!(items[1]["id"], first);
    assert_eq!(items[2]["id"], direct);
    let before: i64 = sqlx::query_scalar("SELECT seq FROM oe_group_request_reviews WHERE id=$1")
        .bind(Uuid::parse_str(&first).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    let older = f
        .call(
            &f.reader,
            &format!("/mine?before={before}"),
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(older["items"], json!([items[2]]));
    for query in [
        "/mine?due_only=true".into(),
        format!("/mine?campaign_id={}", Uuid::new_v4()),
    ] {
        assert_eq!(
            f.call(&f.reader, &query, None, StatusCode::OK).await["items"],
            json!([])
        );
    }
    f.call(
        &f.token,
        &format!("?after_group={}", g.id),
        None,
        StatusCode::BAD_REQUEST,
    )
    .await;
    let lowest = g.seat.min(g.second);
    let after = f
        .call(
            &f.token,
            &format!("?after_group={}&after_seat={lowest}", g.id),
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(after["group_grants"].as_array().unwrap().len(), 1);
    assert_eq!(
        after["group_grants"][0]["seat_id"],
        json!(g.seat.max(g.second))
    );
    g.decide(&first, "remove", SAVED).await;
    g.decide(&next, "remove", STALE).await;
    f.decide(&f.reader, &direct, "keep", SAVED).await;
    assert_eq!(f.mine().await, json!([]));
}
