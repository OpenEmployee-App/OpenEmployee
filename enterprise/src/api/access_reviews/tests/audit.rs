//! Follow assigned decisions through the private journal and redacted outbox.
use super::*;

async fn head(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reconciliation_does_not_restore_old_review_authority(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let owner = f.admin.id();
    let reviewer = f.reviewer;
    let before = head(&pool).await;
    let previous = f.open(1).await;
    let audit = format!("{}/audit", f.page.trim_end_matches("/access-reviews"));
    let export = |token: &str| f.client.get(&audit).bearer_auth(token).send();
    let receiver = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let key = crate::delivery::tests::test_key();
    let sender = Delivery::open(pool.clone(), f.licenses.clone())
        .await
        .unwrap();
    let destination = sender
        .configure(
            &format!("https://{}/test", receiver.local_addr().unwrap()),
            crate::delivery::Format::Https,
            before + 1,
            "fixture",
            &key,
        )
        .await
        .unwrap();
    // Simulate the database restore marker, without touching a live backup.
    let epoch: Uuid = sqlx::query_scalar(
        "UPDATE oe_audit_retention SET review_required=true, stream_epoch=gen_random_uuid(),
         revision=revision+1 WHERE singleton RETURNING stream_epoch",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    f.decide(&f.reader, &previous, "suspend", STALE).await;
    let private = export(&f.subject).await.unwrap();
    assert_eq!(private.status(), StatusCode::FORBIDDEN);
    assert!(private.bytes().await.unwrap().is_empty());
    let withheld = export(&f.token).await.unwrap();
    assert_eq!(withheld.status(), STALE);
    assert!(withheld.bytes().await.unwrap().is_empty());
    assert!(sender.step(destination, &key).await.is_err());
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS (SELECT FROM oe_audit_deliveries WHERE destination=$1)"
        )
        .bind(destination)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    f.call(&f.token, "", Some(f.draft(1)), STALE).await;
    f.client
        .post(format!("{audit}/retention"))
        .bearer_auth(&f.token)
        .json(&json!({"revision":1,"change":{"action":"reconcile","reference":"PRIVATE-recovery"}}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    f.decide(&f.reader, &previous, "suspend", STALE).await;
    let current = f.open(1).await;
    f.decide(&f.reader, &current, "suspend", StatusCode::NO_CONTENT)
        .await;
    let expected = [
        (owner, "access_review.opened"),
        (reviewer, "access_review.decision_denied"),
        (owner, "admin.audit_export_withheld"),
        (owner, "access_review.open_denied"),
        (owner, "audit.restore_reconciled"),
        (reviewer, "access_review.decision_denied"),
        (owner, "access_review.opened"),
        (reviewer, "access_review.suspended"),
        (owner, "admin.audit_exported"),
    ];
    let response = export(&f.token).await.unwrap().error_for_status().unwrap();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let page: Vec<Value> = response.json().await.unwrap();
    let selected: Vec<_> = page
        .iter()
        .filter(|row| row["seq"].as_i64().unwrap() > before)
        .rev()
        .collect();
    // The administrator's own successful inspection is recorded after the page.
    assert_eq!(selected.len(), expected.len() - 1);
    let identities: Vec<(i64, Uuid, Uuid)> = sqlx::query_as(
        "SELECT seq,event_id,stream_epoch FROM oe_audit_evidence WHERE seq>$1 ORDER BY seq",
    )
    .bind(before)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(identities.len(), expected.len());
    for (index, (record, (actor, event))) in selected.iter().zip(expected).enumerate() {
        let (sequence, event_id, stream) = identities[index];
        assert_eq!(record["seq"], sequence);
        assert_eq!(record["event_id"], json!(event_id));
        assert_eq!(record["stream_epoch"], json!(stream));
        assert_eq!(record["event"], event);
        assert_eq!(record["actor_id"], json!(actor));
        assert_eq!(record["stream_epoch"] == json!(epoch), index > 0);
        assert_eq!(record.as_object().unwrap().len(), 9);
        assert!(record.get("detail").is_none() && !record.to_string().contains("PRIVATE"));
    }
    assert!(!f.allowed().await);
    crate::delivery::tests::check_access_receipts(
        &pool,
        before,
        &expected,
        "admin.audit_export_withheld",
    )
    .await;
}

async fn expire(pool: &PgPool, id: &str) {
    sqlx::query("UPDATE oe_access_reviews SET deadline=clock_timestamp() WHERE id=$1")
        .bind(Uuid::parse_str(id).unwrap())
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn assigned_decisions_reach_both_receivers_without_review_contents(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let before = head(&pool).await;
    let owner = f.admin.id();
    let reviewer = f.reviewer;
    let first = f.open(1).await;
    assert_eq!(f.mine().await[0]["id"], first);
    let opened = head(&pool).await;
    f.decide(&f.subject, &first, "keep", MISSING).await;
    f.decide(&f.token, &first, "keep", StatusCode::FORBIDDEN)
        .await;
    f.call(
        &f.reader,
        &format!("/{first}/decision"),
        Some(json!({"decision":"limit", "reference":"not a reference"})),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    expire(&pool, &first).await;
    assert_eq!(head(&pool).await, opened);
    f.decide(&f.reader, &first, "suspend", STALE).await;

    let withdrawn = f.open(1).await;
    f.call(
        &f.token,
        &format!("/{withdrawn}/withdraw"),
        Some(json!({"reference":"PRIVATE-withdraw"})),
        StatusCode::NO_CONTENT,
    )
    .await;
    f.decide(&f.reader, &withdrawn, "keep", STALE).await;

    let complete = f.open(1).await;
    f.decide(&f.reader, &complete, "keep", StatusCode::NO_CONTENT)
        .await;
    f.decide(&f.reader, &complete, "suspend", STALE).await;

    let stale = f.open(1).await;
    sqlx::query("UPDATE local_passkey_accounts SET revision=revision+1 WHERE principal_id=$1")
        .bind(reviewer)
        .execute(&pool)
        .await
        .unwrap();
    f.decide(&f.reader, &stale, "limit", STALE).await;
    let current = f.open(1).await;
    f.decide(&f.reader, &current, "limit", StatusCode::NO_CONTENT)
        .await;
    let page = f.call(&f.token, "", None, StatusCode::OK).await;
    assert_eq!(
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["status"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["limited", "stale", "kept", "withdrawn", "expired"]
    );
    assert_eq!(
        page["grants"][0]["expires_at"],
        page["items"][0]["limit_until"]
    );

    let expected = [
        (owner, "access_review.opened"),
        (reviewer, "access_review.inspected"),
        (reviewer, "access_review.expired_decision_denied"),
        (owner, "access_review.opened"),
        (owner, "access_review.withdrawn"),
        (reviewer, "access_review.withdrawn_decision_denied"),
        (owner, "access_review.opened"),
        (reviewer, "access_review.kept"),
        (reviewer, "access_review.completed_decision_denied"),
        (owner, "access_review.opened"),
        (reviewer, "access_review.decision_denied"),
        (owner, "access_review.opened"),
        (reviewer, "access_review.limited"),
        (owner, "admin.access_reviews_inspected"),
    ];
    let journal: Vec<(String, Value)> =
        sqlx::query_as("SELECT event,detail FROM history WHERE seq>$1 ORDER BY seq")
            .bind(before)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        journal.len(),
        expected.len(),
        "missing access review decision"
    );
    for (event, detail) in journal {
        assert!(!detail.to_string().contains("PRIVATE"));
        if event.ends_with("_denied") {
            assert_eq!(detail, json!({}));
        }
    }
    crate::delivery::tests::check_access_receipts(
        &pool,
        before,
        &expected,
        "access_review.expired_decision_denied",
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_missing_projection_cannot_commit_a_review_or_a_refusal(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let expired = f.open(1).await;
    expire(&pool, &expired).await;
    let current = f.open(1).await;
    let before = head(&pool).await;
    sqlx::query(
        "ALTER TABLE oe_audit_evidence ADD CONSTRAINT stop_access_audit
         CHECK (event NOT LIKE 'access_review.%') NOT VALID",
    )
    .execute(&pool)
    .await
    .unwrap();
    for id in [&expired, &current] {
        f.decide(&f.reader, id, "suspend", StatusCode::SERVICE_UNAVAILABLE)
            .await;
    }
    assert_eq!(head(&pool).await, before);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS (SELECT FROM oe_audit_evidence WHERE seq>$1)
           AND NOT EXISTS (SELECT FROM oe_access_reviews WHERE outcome IS NOT NULL)
           AND EXISTS (SELECT FROM local_roles WHERE id=$2 AND enabled AND revision=1)"
        )
        .bind(before)
        .bind(f.role)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    sqlx::query("ALTER TABLE oe_audit_evidence DROP CONSTRAINT stop_access_audit")
        .execute(&pool)
        .await
        .unwrap();
    f.decide(&f.reader, &expired, "suspend", STALE).await;
    f.decide(&f.reader, &current, "suspend", StatusCode::NO_CONTENT)
        .await;
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT h.event FROM history h JOIN oe_audit_evidence e USING(seq,actor_id,event,at)
         WHERE h.seq>$1 AND h.actor_id=$2 AND e.class='company' ORDER BY h.seq",
    )
    .bind(before)
    .bind(f.reviewer)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        [
            "access_review.expired_decision_denied",
            "access_review.suspended"
        ]
    );
    assert!(!f.allowed().await);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_deadline_crossed_during_projection_leaves_only_the_refusal(pool: PgPool) {
    use std::time::Duration;
    let f = Fixture::new(pool.clone()).await;
    let key = f.open(1).await;
    let id = Uuid::parse_str(&key).unwrap();
    let before = head(&pool).await;
    let mut barrier = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE oe_audit_evidence IN SHARE MODE")
        .execute(&mut *barrier)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE oe_access_reviews SET deadline=clock_timestamp()+interval '3 seconds' WHERE id=$1",
    )
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    let ((), ()) = tokio::join!(f.decide(&f.reader, &key, "suspend", STALE), async {
        tokio::time::timeout(Duration::from_secs(8), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
                    AND relation='oe_audit_evidence'::regclass
                    AND database=(SELECT oid FROM pg_database WHERE datname=current_database()))",
            )
            .fetch_one(&mut *barrier)
            .await
            .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the projection must block on the fixture's table lock");
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT deadline>clock_timestamp() FROM oe_access_reviews WHERE id=$1"
            )
            .bind(id)
            .fetch_one(&mut *barrier)
            .await
            .unwrap()
        );
        sqlx::query(
            "SELECT pg_sleep(greatest(0,extract(epoch FROM deadline-clock_timestamp())))
            FROM oe_access_reviews WHERE id=$1",
        )
        .bind(id)
        .execute(&mut *barrier)
        .await
        .unwrap();
        barrier.commit().await.unwrap();
    });
    let events: Vec<(Uuid,String,Value)> = sqlx::query_as(
        "SELECT h.actor_id,h.event,h.detail FROM history h JOIN oe_audit_evidence e USING(seq,event,actor_id,at)
         WHERE h.seq>$1 ORDER BY h.seq"
    ).bind(before).fetch_all(&pool).await.unwrap();
    assert_eq!(
        events,
        [(
            f.reviewer,
            "access_review.expired_decision_denied".into(),
            json!({})
        )]
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT r.enabled AND r.revision=1 AND a.outcome IS NULL AND a.evidence IS NULL
         FROM oe_access_reviews a JOIN local_roles r ON r.id=a.role_id WHERE a.id=$1"
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
}
