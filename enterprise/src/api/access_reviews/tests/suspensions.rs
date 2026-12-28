use super::*;

const HISTORY: &str = "/suspensions";

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn emergency_receipt_remains_bound_to_the_limited_appointment(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    f.store
        .create_collection(&f.admin, Uuid::new_v4(), "Restricted records")
        .await
        .unwrap();
    let first = f.open(1).await;
    f.decide(&f.reader, &first, "limit", StatusCode::NO_CONTENT)
        .await;
    assert!(f.allowed().await);
    assert!(f.store.collections(&f.employee).await.unwrap().is_empty());
    let prior = f.call(&f.token, "", None, StatusCode::OK).await;
    let limit = &prior["items"][0]["limit_until"];
    let mut next = f.draft(2);
    next["limit_minutes"] = json!(60);
    let next = f.call(&f.token, "", Some(next), StatusCode::CREATED).await;
    let pending = next["id"].as_str().unwrap();
    let stop = json!({"grant":f.scope(2),"reference":"CASE-296"});
    f.call(
        &f.token,
        "/suspend",
        Some(stop.clone()),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert!(!f.allowed().await);
    f.call(&f.token, "/suspend", Some(stop), STALE).await;
    f.decide(&f.reader, pending, "keep", STALE).await;
    for token in [&f.reader, &f.subject] {
        f.call(token, HISTORY, None, StatusCode::FORBIDDEN).await;
    }
    assert!(f.mine().await.as_array().unwrap().is_empty());
    let page = f.call(&f.token, HISTORY, None, StatusCode::OK).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let receipt = &page["items"][0];
    assert_eq!(receipt["actor_id"], json!(f.admin.id()));
    assert_eq!(receipt["subject_id"], json!(f.employee.id()));
    assert_eq!(receipt["role_id"], json!(f.role));
    assert_eq!(receipt["revision"], 2);
    assert_eq!(receipt["reference"], "CASE-296");
    assert_eq!(receipt["prior_limit"], *limit);
    assert_eq!(receipt["review_reference"], "PRIVATE-request");
    assert!(!page.to_string().contains("PRIVATE-review"));
    assert!(page["before"].is_null());

    // The prior review is a fact about a particular revision, not a claim
    // that a fresh appointment remains disabled or has the same deadline.
    f.grant(3, false).await;
    assert!(f.allowed().await);
    f.decide(&f.reader, pending, "limit", STALE).await;
    let open = f.open(4).await;
    sqlx::query("INSERT INTO oe_oidc_bindings(issuer,client_id,subject,principal_id)
        VALUES('https://id.test','first','same-person',$1),('https://id.test','second','same-person',$2)")
        .bind(f.employee.id()).bind(f.reviewer).execute(&pool).await.unwrap();
    f.decide(&f.reader, &open, "limit", STALE).await;
    assert_eq!(f.mine().await, json!([]));
    let again = json!({"grant":f.scope(4),"reference":"CASE-297"});
    f.call(&f.token, "/suspend", Some(again), StatusCode::NO_CONTENT)
        .await;
    assert!(!f.allowed().await);
    f.lapse().await;
    f.call(&f.token, HISTORY, None, StatusCode::PAYMENT_REQUIRED)
        .await;
    f.licenses.import(&f.term).await.unwrap();
    assert!(!f.allowed().await);
    let after = f.call(&f.token, HISTORY, None, StatusCode::OK).await;
    assert_eq!(after["items"].as_array().unwrap().len(), 2);
    assert_eq!(after["items"][1], *receipt);
    assert_eq!(after["items"][0]["reference"], "CASE-297");
    assert_eq!(after["items"][0]["revision"], 4);
    assert!(after["items"][0]["prior_limit"].is_null());
    assert!(after["items"][0]["review_reference"].is_null());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn suspension_pages_are_stable_across_new_records_without_exposing_other_history(
    pool: PgPool,
) {
    let f = Fixture::new(pool.clone()).await;
    let seed = |start: i32, end: i32| {
        sqlx::query(
            "INSERT INTO history(actor_id,event,detail)
             SELECT $1,'access_review.emergency_suspended',jsonb_build_object(
               'role_id',gen_random_uuid(),'revision',1,'subject',$2::uuid,
               'reference','CASE-'||n,'unrelated','PRIVATE-extra')
             FROM generate_series($3::int,$4::int) n ORDER BY n",
        )
        .bind(f.admin.id())
        .bind(f.employee.id())
        .bind(start)
        .bind(end)
    };
    seed(1, 51).execute(&pool).await.unwrap();
    let first = f.call(&f.token, HISTORY, None, StatusCode::OK).await;
    assert_eq!(first["items"].as_array().unwrap().len(), 50);
    assert_eq!(first["items"][0]["reference"], "CASE-51");
    assert_eq!(first["items"][49]["reference"], "CASE-2");
    assert!(!first.to_string().contains("PRIVATE-extra"));
    seed(52, 52).execute(&pool).await.unwrap();
    let next = format!("{HISTORY}?before={}", first["before"].as_str().unwrap());
    let last = f.call(&f.token, &next, None, StatusCode::OK).await;
    assert_eq!(last["items"].as_array().unwrap().len(), 1);
    assert_eq!(last["items"][0]["reference"], "CASE-1");
    assert!(last["items"][0]["label"].is_null());
    assert!(last["before"].is_null());
    let seen: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM history
        WHERE actor_id=$1 AND event='admin.access_reviews_inspected' AND detail='{}'",
    )
    .bind(f.admin.id())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(seen, 2);
}
