use super::*;

async fn head(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn refused_campaigns_keep_only_the_verified_administrator_and_operation(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let mut request = f.campaign().await;
    request["repeat"] = json!({"every_days":7,"cycles":3});
    let owner = f.admin.id();
    let before = head(&pool).await;
    let evidence = Some(json!({"reference":"PRIVATE-stop"}));
    f.call(
        &f.reader,
        "/campaigns",
        Some(request.clone()),
        StatusCode::FORBIDDEN,
    )
    .await;
    let mut invalid = request.clone();
    invalid["reference"] = json!("bad reference");
    f.call(&f.token, "/campaigns", Some(invalid), INVALID).await;
    assert_eq!(head(&pool).await, before);

    // The first failure stages one appointment, the second two complete
    // appointments and a subset of the schedule beyond the licensed term.
    let mut partial = request.clone();
    partial["grants"][1]["revision"] = json!(2);
    f.call(&f.token, "/campaigns", Some(partial), STALE).await;
    let mut truncated = request.clone();
    truncated["repeat"]["every_days"] = json!(20);
    f.call(&f.token, "/campaigns", Some(truncated), STALE).await;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS (SELECT FROM oe_access_reviews)
            AND NOT EXISTS (SELECT FROM oe_access_review_cycles)"
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    );

    let campaign = f
        .call(&f.token, "/campaigns", Some(request.clone()), CREATED)
        .await;
    let id = campaign["id"].as_str().unwrap();
    let one = review(&campaign, &f.scope(1));
    f.call(&f.token, "/campaigns", Some(request), STALE).await;
    f.call(&f.token, "", Some(f.draft(1)), STALE).await;
    for status in [SAVED, STALE] {
        f.call(
            &f.token,
            &format!("/campaigns/{id}/stop-repeats"),
            evidence.clone(),
            status,
        )
        .await;
    }
    for status in [SAVED, STALE] {
        f.call(
            &f.token,
            &format!("/{one}/withdraw"),
            evidence.clone(),
            status,
        )
        .await;
    }
    f.stop_campaign(id, SAVED).await;
    f.stop_campaign(id, STALE).await;
    f.stop_campaign(&Uuid::new_v4().to_string(), STALE).await;
    let stop = Some(json!({"grant":f.scope(1),"reference":"PRIVATE-incident"}));
    f.call(&f.token, "/suspend", stop.clone(), SAVED).await;
    f.call(&f.token, "/suspend", stop, STALE).await;
    assert!(!f.allowed().await);

    let expected = [
        (owner, "access_review.campaign_open_denied"),
        (owner, "access_review.campaign_open_denied"),
        (owner, "access_review.campaign_opened"),
        (owner, "access_review.campaign_open_denied"),
        (owner, "access_review.open_denied"),
        (owner, "access_review.repeats_stopped"),
        (owner, "access_review.stop_repeats_denied"),
        (owner, "access_review.withdrawn"),
        (owner, "access_review.withdraw_denied"),
        (owner, "access_review.campaign_withdrawn"),
        (owner, "access_review.campaign_withdraw_denied"),
        (owner, "access_review.campaign_withdraw_denied"),
        (owner, "access_review.emergency_suspended"),
        (owner, "access_review.emergency_suspend_denied"),
    ];
    let denied: Vec<Value> = sqlx::query_scalar(
        "SELECT detail FROM history WHERE seq>$1 AND event LIKE 'access_review.%_denied'",
    )
    .bind(before)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(denied, vec![json!({}); 9]);
    crate::delivery::tests::check_access_receipts(
        &pool,
        before,
        &expected,
        "access_review.stop_repeats_denied",
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn the_previous_grant_cannot_be_withdrawn_or_suspended_after_reappointment(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let old = f.open(1).await;
    f.grant(1, false).await;
    let before = head(&pool).await;
    let withdraw = format!("/{old}/withdraw");
    let stale = Some(json!({"grant":f.scope(1),"reference":"PRIVATE-expired"}));
    f.call(
        &f.token,
        &withdraw,
        Some(json!({"reference":"PRIVATE-withdraw"})),
        STALE,
    )
    .await;
    f.call(&f.token, "/suspend", stale, STALE).await;
    f.decide(&f.reader, &old, "suspend", STALE).await;
    let current = f.open(2).await;
    f.decide(&f.reader, &current, "keep", SAVED).await;
    crate::delivery::tests::check_access_receipts(
        &pool,
        before,
        &[
            (f.admin.id(), "access_review.withdraw_denied"),
            (f.admin.id(), "access_review.emergency_suspend_denied"),
            (f.reviewer, "access_review.decision_denied"),
            (f.admin.id(), "access_review.opened"),
            (f.reviewer, "access_review.kept"),
        ],
        "access_review.emergency_suspend_denied",
    )
    .await;
    assert!(f.allowed().await);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn unknown_and_unowned_targets_have_identical_conflicts_and_receipts(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let second: Uuid = sqlx::query_scalar(
        "INSERT INTO principals(id,kind,name) VALUES(gen_random_uuid(),'admin','Second admin') RETURNING id"
    ).fetch_one(&pool).await.unwrap();
    let other = f.store.recovery_session(second).await.unwrap();
    let mut request = f.campaign().await;
    request["repeat"] = json!({"every_days":7,"cycles":3});
    let created = f.call(&f.token, "/campaigns", Some(request), CREATED).await;
    let series = created["id"].as_str().unwrap();
    let one = review(&created, &f.scope(1));
    let before = head(&pool).await;
    let mut expected = Vec::new();
    for (prefix, target, action, event) in [
        ("", one, "withdraw", "access_review.withdraw_denied"),
        (
            "/campaigns",
            series,
            "withdraw",
            "access_review.campaign_withdraw_denied",
        ),
        (
            "/campaigns",
            series,
            "stop-repeats",
            "access_review.stop_repeats_denied",
        ),
    ] {
        for id in [target.to_string(), Uuid::new_v4().to_string()] {
            let response = f
                .client
                .post(format!("{}{prefix}/{id}/{action}", f.page))
                .bearer_auth(&other)
                .json(&json!({"reference":"PRIVATE-other"}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), STALE);
            assert!(response.bytes().await.unwrap().is_empty());
            expected.push((second, event));
        }
    }
    let rows: Vec<Value> = sqlx::query_scalar("SELECT detail FROM history WHERE seq>$1")
        .bind(before)
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(rows, vec![json!({}); expected.len()]);
    crate::delivery::tests::check_access_receipts(
        &pool,
        before,
        &expected,
        "access_review.campaign_withdraw_denied",
    )
    .await;
    assert_eq!(f.mine().await.as_array().unwrap().len(), 2);
    f.stop_campaign(series, SAVED).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn unavailable_audit_cannot_leave_a_partial_schedule_or_suspend_a_grant(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let mut request = f.campaign().await;
    request["repeat"] = json!({"every_days":7,"cycles":3});
    let before = head(&pool).await;
    sqlx::query(
        "ALTER TABLE oe_audit_evidence ADD CONSTRAINT stop_access_audit
            CHECK (event NOT LIKE 'access_review.%') NOT VALID",
    )
    .execute(&pool)
    .await
    .unwrap();
    for revision in [1, 2] {
        request["grants"][1]["revision"] = json!(revision);
        f.call(
            &f.token,
            "/campaigns",
            Some(request.clone()),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await;
        f.call(
            &f.token,
            "/suspend",
            Some(json!({"grant":f.scope(revision),"reference":"PRIVATE-hold"})),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await;
    }
    assert_eq!(head(&pool).await, before);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS (SELECT FROM oe_access_reviews)
            AND NOT EXISTS (SELECT FROM oe_access_review_cycles)
            AND NOT EXISTS (SELECT FROM oe_audit_evidence WHERE seq>$1)
            AND EXISTS (SELECT FROM local_roles WHERE id=$2 AND revision=1 AND enabled)"
        )
        .bind(before)
        .bind(f.role)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
}
