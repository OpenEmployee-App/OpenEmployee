use super::*;
use sqlx::migrate::Migrator;

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn issue_import_upgrade_leaves_existing_links_and_unassigned_items_alone(pool: sqlx::PgPool) {
    let previous = Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version < 153)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    previous.run(&pool).await.unwrap();
    let store = Store { pool: pool.clone() };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let connection: Uuid = sqlx::query_scalar(
        "INSERT INTO connections(id,label,provider,endpoint)
         VALUES(gen_random_uuid(),'Tracker','github.issues','https://api.github.com/repos/example/desk')
         RETURNING id",
    ).fetch_one(&pool).await.unwrap();
    let seat = fixture.seats[0];
    let task = crate::tests::prior_task(&pool, &admin, seat, "Already linked").await;
    sqlx::query("INSERT INTO tracker_assignees VALUES($1,'assigned', $2), ($1,'no-link', $2)")
        .bind(connection)
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tracker_links(task_id,connection_id,external_item,revision,upstream_id,upstream_assignee,
            suspended,next_sync_at) VALUES($1,$2,'7',5,'671','assigned',true,now()+interval '3 hours')",
    ).bind(task.id).bind(connection).execute(&pool).await.unwrap();
    let state = || {
        sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT jsonb_build_array(to_jsonb(l),to_jsonb(t),
            (SELECT count(*) FROM tasks), (SELECT count(*) FROM intake))
         FROM tracker_links l JOIN tasks t ON t.id=l.task_id WHERE l.task_id=$1",
        )
        .bind(task.id)
        .fetch_one(&pool)
    };
    let before = state().await.unwrap();
    Store::from_pool(pool.clone()).await.unwrap();
    assert_eq!(state().await.unwrap(), before);
    // Upgrading pre-generation mappings preserves both assignees, including
    // the one without a linked issue, and leaves the old link untouched.
    let upgraded: Vec<(String, Uuid, i64)> = sqlx::query_as(
        "SELECT external_actor,seat_id,generation FROM tracker_assignees
         WHERE connection_id=$1 ORDER BY external_actor",
    )
    .bind(connection)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        upgraded,
        vec![
            ("assigned".to_owned(), seat, 1),
            ("no-link".to_owned(), seat, 1)
        ]
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM issue_import_reviews")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn tracker_upgrade_invalidates_unpinned_assignments_and_keeps_backoff(pool: sqlx::PgPool) {
    let previous = Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version < 150)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    previous.run(&pool).await.unwrap();
    let store = Store { pool: pool.clone() };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let connection: Uuid = sqlx::query_scalar(
        "INSERT INTO connections(id,label,provider,endpoint)
         VALUES(gen_random_uuid(),'Tracker','jira.cloud','https://example.invalid') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut links = Vec::new();
    for (i, key) in ["OPS-7", "OPS-8"].into_iter().enumerate() {
        let task = crate::tests::prior_task(&pool, &admin, fixture.seats[0], key).await;
        sqlx::query(
            "INSERT INTO tracker_links(task_id,connection_id,external_item,revision,upstream_assignee,
              synced_at,next_sync_at,failures)
             VALUES($1,$2,$3,9,'owner',clock_timestamp(),clock_timestamp()+interval '4 hours',$4)",
        )
        .bind(task.id)
        .bind(connection)
        .bind(key)
        .bind(i as i32)
        .execute(&pool)
        .await
        .unwrap();
        links.push(task.id);
    }
    let upgraded = Store::from_pool(pool.clone()).await.unwrap();
    assert!(upgraded.due_trackers().await.unwrap().is_empty());
    for (i, id) in links.into_iter().enumerate() {
        assert!(upgraded.claim_tracker(id).await.unwrap().is_none());
        let health = upgraded.tracker_health(&admin, id).await.unwrap().unwrap();
        assert!(health.requires_identity_review && health.suspended);
        assert!(!health.fresh && health.upstream_id.is_none());
        assert_eq!(
            health.next_sync_at > Utc::now() + chrono::Duration::hours(3),
            i == 1
        );
        assert_eq!(health.upstream_assignee.as_deref(), Some("owner"));
        // A pre-upgrade poll is fenced. A stale binary cannot restore
        // freshness even if it claims the new revision after the upgrade.
        assert!(
            sqlx::query(
                "UPDATE tracker_links SET synced_at=now() WHERE task_id=$1 AND revision=10"
            )
            .bind(id)
            .execute(&pool)
            .await
            .is_err()
        );
    }
}
