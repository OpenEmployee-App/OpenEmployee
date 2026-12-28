use super::*;
use crate::delivery::tests::check_posture_receipts as check_delivery;
use std::time::Duration;

impl Inbox {
    async fn no_read(&self) {
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT NOT EXISTS(SELECT FROM history WHERE event='quarantine.mail_read')
              AND NOT EXISTS(SELECT FROM oe_audit_evidence WHERE event='quarantine.mail_read')
              AND NOT EXISTS(SELECT FROM oe_mail_quarantine WHERE released_at IS NOT NULL)"
            )
            .fetch_one(&self.f.pool)
            .await
            .unwrap()
        );
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn removing_inbox_access_during_inspection_cannot_release_an_excerpt(pool: PgPool) {
    let m = Inbox::new(pool, Preset::GoogleGmail).await;
    m.offer().await;
    let hold = m.f.pause_read().await;
    let remove = async {
        m.f.waiting().await;
        tokio::time::timeout(
            Duration::from_secs(10),
            m.f.core.remove_inbox(&m.f.admin, m.connection, m.source),
        )
        .await
        .unwrap()
        .unwrap();
        hold.commit().await.unwrap();
    };
    tokio::join!(m.read(&m.f.author, STALE), remove);
    m.no_read().await;
    assert_eq!(m.mine().await, json!([]));
    assert!(m.f.core.claim_live().await.unwrap().is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn pausing_the_worker_during_inspection_withholds_the_message(pool: PgPool) {
    let m = Inbox::new(pool, Preset::MicrosoftGraph).await;
    m.offer().await;
    let hold = m.f.pause_read().await;
    let pause = async {
        m.f.waiting().await;
        tokio::time::timeout(
            Duration::from_secs(10),
            m.f.core.pause_seat(&m.f.admin, m.f.seat, true),
        )
        .await
        .unwrap()
        .unwrap();
        hold.commit().await.unwrap();
    };
    tokio::join!(m.read(&m.f.author, STALE), pause);
    m.no_read().await;
    assert_eq!(m.mine().await, json!([]));
    assert_eq!(
        m.f.core
            .detail(&m.f.admin, m.task)
            .await
            .unwrap()
            .task
            .state,
        "waiting"
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_administrator_can_withdraw_while_the_inspection_is_being_journaled(pool: PgPool) {
    let m = Inbox::new(pool.clone(), Preset::GoogleGmail).await;
    let f = &m.f;
    let before = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    m.offer().await;
    let hold = m.f.pause_read().await;
    let withdraw = async {
        m.f.waiting().await;
        tokio::time::timeout(
            Duration::from_secs(10),
            f.call(&f.token, &m.path("withdraw"), Some(json!({})), SAVED),
        )
        .await
        .unwrap();
        hold.commit().await.unwrap();
    };
    tokio::join!(m.read(&f.author, STALE), withdraw);
    m.no_read().await;
    let expected = [
        (f.admin.id(), Some(m.task), "quarantine.mail_read_offered"),
        (f.admin.id(), None, "quarantine.mail_read_withdrawn"),
    ];
    check_delivery(&pool, before, &expected, "quarantine.mail_read_offered").await;
    assert_eq!(m.mine().await, json!([]));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_delayed_message_read_rolls_back_at_expiry(pool: PgPool) {
    let m = Inbox::new(pool.clone(), Preset::MicrosoftGraph).await;
    m.offer().await;
    let hold = m.f.pause_read().await;
    let expire = async {
        m.f.waiting().await;
        sqlx::query("UPDATE oe_mail_quarantine SET expires_at=clock_timestamp()")
            .execute(&pool)
            .await
            .unwrap();
        hold.commit().await.unwrap();
    };
    tokio::join!(m.read(&m.f.author, STALE), expire);
    m.no_read().await;
    let past =
        m.f.call(&m.f.token, "quarantine?history=true", None, StatusCode::OK)
            .await;
    assert_eq!(past["items"][0]["status"], "expired");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_reconnected_mailbox_cannot_serve_the_old_item(pool: PgPool) {
    let m = Inbox::new(pool.clone(), Preset::GoogleGmail).await;
    let f = &m.f;
    m.offer().await;
    f.core
        .remove_inbox(&f.admin, m.connection, m.source)
        .await
        .unwrap();
    let role_digest = sqlx::query_scalar("SELECT role_digest FROM seats WHERE id=$1")
        .bind(f.seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let replacement = f
        .core
        .configure_inbox(
            &f.admin,
            m.connection,
            InboxConfig {
                seat_id: f.seat,
                role_digest,
                duty: "confirm".into(),
                lookback_hours: 1,
            },
        )
        .await
        .unwrap();
    assert_ne!(replacement, m.source);
    m.read(&f.author, STALE).await;
    m.no_read().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn simultaneous_opens_deliver_one_private_read_receipt_to_each_receiver(pool: PgPool) {
    let m = Inbox::new(pool.clone(), Preset::GoogleGmail).await;
    let f = &m.f;
    let before = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    m.offer().await;
    let send = || {
        f.client
            .post(format!("{}/{}", f.url, m.path("read")))
            .bearer_auth(&f.author)
            .json(&json!({}))
            .send()
    };
    let (left, right) = tokio::join!(send(), send());
    let mut outcomes = vec![];
    for response in [left.unwrap(), right.unwrap()] {
        let status = response.status();
        outcomes.push(status.as_u16());
        let body = response.text().await.unwrap();
        if status.is_success() {
            assert!(!body.contains("PRIVATE"));
            assert!(body.contains("Check order [redacted]"));
        } else {
            assert!(body.is_empty());
        }
    }
    outcomes.sort();
    assert_eq!(outcomes, [200, 409]);
    let expected = [
        (f.admin.id(), Some(m.task), "quarantine.mail_read_offered"),
        (f.employee.id(), Some(m.task), "quarantine.mail_read"),
    ];
    check_delivery(&pool, before, &expected, "quarantine.mail_read_offered").await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn replacing_the_original_message_during_an_audit_wait_prevents_release(pool: PgPool) {
    let m = Inbox::new(pool.clone(), Preset::MicrosoftGraph).await;
    m.offer().await;
    let hold = m.f.pause_read().await;
    let replace = async {
        m.f.waiting().await;
        // The visible masked copy would be identical. The provider item is not.
        sqlx::query("UPDATE mail_items SET message_id='different' WHERE task_id=$1")
            .bind(m.task)
            .execute(&pool)
            .await
            .unwrap();
        hold.commit().await.unwrap();
    };
    tokio::join!(m.read(&m.f.author, STALE), replace);
    m.no_read().await;
    assert_eq!(m.mine().await, json!([]));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn renewed_reviewer_enrollment_requires_a_new_offer(pool: PgPool) {
    let m = Inbox::new(pool.clone(), Preset::GoogleGmail).await;
    m.offer().await;
    let f = &m.f;
    sqlx::query("UPDATE local_passkey_accounts SET revision=revision+1 WHERE principal_id=$1")
        .bind(f.employee.id())
        .execute(&pool)
        .await
        .unwrap();
    m.read(&f.author, STALE).await;
    assert_eq!(m.mine().await, json!([]));
    m.no_read().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_offer_never_overrides_a_later_company_deny_and_cannot_resume_after_unblocking(
    pool: PgPool,
) {
    let m = Inbox::new(pool.clone(), Preset::MicrosoftGraph).await;
    m.offer().await;
    let f = &m.f;
    for (revision, denied) in [(0, vec!["mail.message"]), (1, vec![])] {
        f.call(
            &f.token,
            "policy",
            Some(json!({"expected_revision":revision,"rules":{"deny_model_sources":denied}})),
            StatusCode::OK,
        )
        .await;
        m.read(&f.author, STALE).await;
        assert_eq!(m.mine().await, json!([]));
    }
    m.no_read().await;
}
