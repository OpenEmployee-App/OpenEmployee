use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reappointing_an_owner_does_not_reinstate_authority(pool: sqlx::PgPool) {
    let c = Case::new(pool, false).await;
    let id = c.accepted().await;
    let lease = c.store.claim_live().await.unwrap().unwrap();
    for role in ["member", "owner"] {
        c.store
            .add_membership(&c.admin, c.recipient.id(), c.recipient_team, role)
            .await
            .unwrap();
    }
    assert!(matches!(
        c.store.delegate_peer(&lease, id).await,
        Err(Error::Denied)
    ));
    let response = c.store.delegation(&c.sender, id).await.unwrap();
    assert_eq!(response["status"], "expired");
    assert!(response["acceptance"].is_null());
    assert_eq!(c.site.reads.load(Ordering::SeqCst), 0);
    c.store.revoke_peer_delegation(&c.sender, id).await.unwrap();
    let replacement = c.accepted().await;
    assert_ne!(id, replacement);
    c.store.delegate_peer(&lease, replacement).await.unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn restarting_a_restored_seat_does_not_replay_the_agreement(pool: sqlx::PgPool) {
    let c = Case::new(pool.clone(), false).await;
    let id = c.accepted().await;
    let before = c.store.delegation(&c.sender, id).await.unwrap();
    crate::backup::pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    let session = c.store.recovery_session(c.admin.id()).await.unwrap();
    let admin = c.store.authenticate(&session).await.unwrap();
    for seat in [c.source, c.destination] {
        c.store.pause_seat(&admin, seat, false).await.unwrap();
    }
    let lease = c.store.claim_live().await.unwrap().unwrap();
    assert!(matches!(
        c.store.delegate_peer(&lease, id).await,
        Err(Error::Denied)
    ));
    let after = c.store.delegation(&admin, id).await.unwrap();
    assert_eq!(after["digest"], before["digest"]);
    assert_eq!(after["status"], "expired");
    assert_eq!(after["commitment_id"], c.promise.to_string());
    assert!(after["child_id"].is_null());
    assert_eq!(c.site.reads.load(Ordering::SeqCst), 0);
    let inbox = c
        .store
        .handoff_inbox(&admin, "", "all", None)
        .await
        .unwrap();
    assert_eq!(inbox["items"][0]["status"], after["status"]);
    let instant = |v: &Value| {
        serde_json::from_value::<chrono::DateTime<Utc>>(v["expires_at"].clone()).unwrap()
    };
    assert_eq!(instant(&inbox["items"][0]), instant(&after));
    assert!(instant(&after) < instant(&before));
    let detail = c.store.handoff_review(&admin, id).await.unwrap();
    assert_eq!(detail["status"], "expired");
    assert_eq!(instant(&detail), instant(&after));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn only_a_relevant_departure_ends_the_agreement(pool: sqlx::PgPool) {
    let c = Case::new(pool.clone(), true).await;
    let id = c.accepted().await;
    let unrelated = c.store.add_team(&c.admin, "Unrelated").await.unwrap().id;
    for role in ["owner", "member"] {
        c.store
            .add_membership(&c.admin, c.recipient.id(), unrelated, role)
            .await
            .unwrap();
    }
    assert_eq!(
        c.store.delegation(&c.sender, id).await.unwrap()["status"],
        "accepted"
    );
    let lease = c.store.claim_live().await.unwrap().unwrap();
    for enabled in [false, true] {
        sqlx::query("UPDATE principals SET enabled=$2 WHERE id=$1")
            .bind(c.recipient.id())
            .bind(enabled)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert!(matches!(
        c.store.delegate_peer(&lease, id).await,
        Err(Error::Denied)
    ));
    assert_eq!(
        c.store.delegation(&c.sender, id).await.unwrap()["status"],
        "expired"
    );
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 0);
}
