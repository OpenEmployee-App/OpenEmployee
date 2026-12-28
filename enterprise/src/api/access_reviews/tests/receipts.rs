use super::*;

const CHECK: &str = "/mine/receipt";

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_personal_receipt_confirms_only_the_exact_committed_decision(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let id = f.open(1).await;
    let receipt =
        json!({"id":id,"kind":"direct","decision":"suspend","reference":"PRIVATE-review"});
    f.call(&f.reader, CHECK, Some(receipt.clone()), MISSING)
        .await;
    f.decide(&f.reader, &id, "suspend", StatusCode::NO_CONTENT)
        .await;
    assert_eq!(f.mine().await, json!([]));
    assert!(!f.allowed().await);
    for (field, value) in [
        ("id", json!(Uuid::new_v4())),
        ("kind", json!("group_role")),
        ("decision", json!("keep")),
        ("reference", json!("private-review")),
    ] {
        let mut other = receipt.clone();
        other[field] = value;
        f.call(&f.reader, CHECK, Some(other), MISSING).await;
    }
    f.call(&f.subject, CHECK, Some(receipt.clone()), MISSING)
        .await;
    let other = f
        .store
        .add_employee(&f.admin, "Temporary user")
        .await
        .unwrap();
    let impersonated = f.store.employee_session(&f.admin, other.id).await.unwrap();
    for token in [&impersonated, &f.token] {
        f.call(token, CHECK, Some(receipt.clone()), StatusCode::FORBIDDEN)
            .await;
    }
    for _ in 0..2 {
        assert_eq!(
            f.call(&f.reader, CHECK, Some(receipt.clone()), StatusCode::OK)
                .await,
            json!({"confirmed":true})
        );
    }
    assert!(!f.allowed().await);
    let events: Vec<(String, Value)> = sqlx::query_as(
        "SELECT event,detail FROM history WHERE actor_id=$1
           AND event LIKE 'access_review.%' ORDER BY seq",
    )
    .bind(f.reviewer)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].0, "access_review.suspended");
    for entry in &events[1..] {
        assert_eq!(entry, &("access_review.inspected".into(), json!({})));
    }
    // The next appointment never inherits the earlier decision or its receipt.
    f.grant(2, false).await;
    let mut replacement = receipt.clone();
    replacement["id"] = json!(f.open(3).await);
    f.call(&f.reader, CHECK, Some(replacement.clone()), MISSING)
        .await;
    f.call(
        &f.token,
        &format!("/{}/withdraw", replacement["id"].as_str().unwrap()),
        Some(json!({"reference":"PRIVATE-review"})),
        StatusCode::NO_CONTENT,
    )
    .await;
    f.call(&f.reader, CHECK, Some(replacement), MISSING).await;
    sqlx::query("UPDATE oe_access_reviews SET deadline=clock_timestamp() WHERE id=$1")
        .bind(Uuid::parse_str(&id).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    f.call(&f.reader, CHECK, Some(receipt), MISSING).await;
    assert!(f.allowed().await);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn receipt_checks_do_not_survive_changed_enrollment_term_or_restore(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let id = f.open(1).await;
    f.decide(&f.reader, &id, "keep", StatusCode::NO_CONTENT)
        .await;
    let first = json!({"id":id,"kind":"direct","decision":"keep","reference":"PRIVATE-review"});
    f.call(&f.reader, CHECK, Some(first.clone()), StatusCode::OK)
        .await;
    f.lapse().await;
    f.call(
        &f.reader,
        CHECK,
        Some(first.clone()),
        StatusCode::PAYMENT_REQUIRED,
    )
    .await;
    f.licenses.import(&f.term).await.unwrap();
    sqlx::query("UPDATE local_passkey_accounts SET revision=revision+1 WHERE principal_id=$1")
        .bind(f.reviewer)
        .execute(&pool)
        .await
        .unwrap();
    f.call(&f.reader, CHECK, Some(first), MISSING).await;
    let fresh = f.open(1).await;
    f.decide(&f.reader, &fresh, "limit", StatusCode::NO_CONTENT)
        .await;
    let second =
        json!({"id":fresh,"kind":"direct","decision":"limit","reference":"PRIVATE-review"});
    f.call(&f.reader, CHECK, Some(second.clone()), StatusCode::OK)
        .await;
    sqlx::query("UPDATE oe_audit_retention SET review_required=true")
        .execute(&pool)
        .await
        .unwrap();
    f.call(&f.reader, CHECK, Some(second.clone()), MISSING)
        .await;
    sqlx::query(
        "UPDATE oe_audit_retention SET review_required=false,stream_epoch=gen_random_uuid()",
    )
    .execute(&pool)
    .await
    .unwrap();
    f.call(&f.reader, CHECK, Some(second), MISSING).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_new_identity_or_paid_term_cannot_confirm_an_earlier_vote(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    for identity_change in [true, false] {
        let id = f.open(1).await;
        f.decide(&f.reader, &id, "keep", StatusCode::NO_CONTENT)
            .await;
        let check = json!({"id":id,"kind":"direct","decision":"keep","reference":"PRIVATE-review"});
        f.call(&f.reader, CHECK, Some(check.clone()), StatusCode::OK)
            .await;
        if identity_change {
            sqlx::query("UPDATE principals SET identity_revision=gen_random_uuid() WHERE id=$1")
                .bind(f.reviewer)
                .execute(&pool)
                .await
                .unwrap();
        } else {
            let mut term = f.licenses.require().await.unwrap();
            term.revision += 1;
            let (issuer, _) = signer();
            f.licenses.import(&issue(&issuer, &term)).await.unwrap();
        }
        f.call(&f.reader, CHECK, Some(check), MISSING).await;
    }
}
