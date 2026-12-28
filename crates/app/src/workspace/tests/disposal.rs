use super::*;
use chrono::{Duration as Delta, Utc};
use openemployee_store::{Error, Human, WorkspaceController};
use serde_json::json;

#[cfg(target_os = "linux")]
mod disk;

async fn fixture(pool: &PgPool) -> (Store, Human, WorkspaceController, Uuid, Uuid) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let f = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&f.admin_token).await.unwrap();
    let host = store
        .start_workspace_controller(HOST, WorkspaceProvider::Simulated, 2, 300)
        .await
        .unwrap();
    (store, admin, host, f.seats[0], f.seats[1])
}

async fn expire(pool: &PgPool, seat: Uuid) {
    let row=sqlx::query("UPDATE workspaces SET retired_until=clock_timestamp() WHERE seat_id=$1 AND retired_until IS NOT NULL")
        .bind(seat).execute(pool).await.unwrap();
    assert_eq!(row.rows_affected(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn archive_cleanup_waits_for_shutdown_tasks_and_promises(pool: PgPool) {
    let (store, admin, mut host, seat, other) = fixture(&pool).await;
    let task = store
        .submit(&admin, seat, "Confirm remittance", json!({}), "handoff")
        .await
        .unwrap();
    let promise = store
        .create_commitment(&admin, task.id, "Send details", Utc::now() + Delta::days(2))
        .await
        .unwrap();
    store
        .request_workspace(&admin, seat, request())
        .await
        .unwrap();
    let boot = host.next().await.unwrap().unwrap();
    host.finish(&boot, true).await.unwrap();
    store.retire_workspace(&admin, seat, 30).await.unwrap();
    expire(&pool, seat).await;
    assert!(host.prepare_archive().await.unwrap().is_none());
    let stop = host.next().await.unwrap().unwrap();
    assert_eq!(stop.action, VmAction::Stop);
    assert!(host.prepare_archive().await.unwrap().is_none());
    host.finish(&stop, true).await.unwrap();
    assert!(host.prepare_archive().await.unwrap().is_none());
    store
        .close_manually(&admin, task.id, task.revision, "No more steps")
        .await
        .unwrap();
    assert_eq!(store.commitments(&admin).await.unwrap()[0].id, promise.id);
    assert!(host.prepare_archive().await.unwrap().is_none());
    assert_eq!(
        store
            .workspace_status(&admin, seat)
            .await
            .unwrap()
            .archive_cleanup
            .as_deref(),
        Some("blocked")
    );

    // A blocked archive must not starve the next eligible one.
    store
        .request_workspace(&admin, other, request())
        .await
        .unwrap();
    store.retire_workspace(&admin, other, 3).await.unwrap();
    assert!(host.prepare_archive().await.unwrap().is_none());
    expire(&pool, other).await;
    let claim = host.prepare_archive().await.unwrap().unwrap();
    assert!(
        !host
            .apply_archive(&claim, |id, _, _| {
                assert_eq!(id, other);
                false
            })
            .await
            .unwrap()
    );
    assert_eq!(
        store
            .workspace_status(&admin, other)
            .await
            .unwrap()
            .archive_cleanup
            .as_deref(),
        Some("manual")
    );
    assert!(host.prepare_archive().await.unwrap().is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn archive_cleanup_rechecks_attempt_owner_and_disabled_seat_at_dispatch(pool: PgPool) {
    let (store, admin, mut host, seat, _) = fixture(&pool).await;
    store
        .request_workspace(&admin, seat, request())
        .await
        .unwrap();
    store.retire_workspace(&admin, seat, 1).await.unwrap();
    expire(&pool, seat).await;
    let old = host.prepare_archive().await.unwrap().unwrap();
    let denied = |_, _, _| panic!("stale archive reached the disk");
    drop(host);
    let mut host = power::reconnect(&store, HOST, WorkspaceProvider::Simulated).await;
    assert!(matches!(
        host.apply_archive(&old, denied).await,
        Err(Error::Conflict(_))
    ));
    let prior = host.prepare_archive().await.unwrap().unwrap();
    let claim = host.prepare_archive().await.unwrap().unwrap();
    assert!(host.apply_archive(&prior, denied).await.is_err());
    let enabled = |yes| {
        sqlx::query("UPDATE principals SET enabled=$2 WHERE id=(SELECT principal_id FROM seats WHERE id=$1)")
        .bind(seat).bind(yes).execute(&pool)
    };
    enabled(true).await.unwrap();
    assert!(host.apply_archive(&claim, denied).await.is_err());
    assert_eq!(
        store
            .workspace_status(&admin, seat)
            .await
            .unwrap()
            .archive_cleanup
            .as_deref(),
        Some("blocked")
    );
    enabled(false).await.unwrap();
    sqlx::query("UPDATE workspaces SET generation=generation+1 WHERE seat_id=$1")
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
    assert!(host.apply_archive(&claim, denied).await.is_err());
    assert!(host.prepare_archive().await.unwrap().is_none());
    assert_eq!(
        store
            .workspace_status(&admin, seat)
            .await
            .unwrap()
            .archive_cleanup
            .as_deref(),
        Some("manual")
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn archive_cleanup_cannot_cross_a_backup_restore(pool: PgPool) {
    let (store, admin, mut host, seat, _) = fixture(&pool).await;
    store
        .request_workspace(&admin, seat, request())
        .await
        .unwrap();
    store.retire_workspace(&admin, seat, 3).await.unwrap();
    expire(&pool, seat).await;
    let claim = host.prepare_archive().await.unwrap().unwrap();
    crate::backup::pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    let snapshot: (String, bool) = sqlx::query_as(
        "SELECT d.state,w.simulation_disk<>d.disk_id FROM workspace_archive_disposals d
         JOIN workspaces w USING (seat_id) WHERE d.seat_id=$1",
    )
    .bind(seat)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(snapshot, ("restored".into(), true));
    assert!(
        host.apply_archive(&claim, |_, _, _| panic!("restored cleanup"))
            .await
            .is_err()
    );
    assert!(host.prepare_archive().await.unwrap().is_none());
}

#[sqlx::test(migrations = false)]
#[ignore = "requires a disposable Postgres cluster"]
async fn upgrading_an_expired_archive_cannot_adopt_a_legacy_disk(pool: PgPool) {
    use sqlx::migrate::Migrator;
    Migrator {
        migrations: openemployee_store::MIGRATOR
            .iter()
            .filter(|m| m.version < 178)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    }
    .run(&pool)
    .await
    .unwrap();
    let seat = Uuid::new_v4();
    sqlx::query(
        "WITH team AS (INSERT INTO teams VALUES(gen_random_uuid(),'Legacy') RETURNING id),
         agent AS (INSERT INTO principals(id,name,kind,enabled) VALUES(gen_random_uuid(),'Old worker','agent',false) RETURNING id),
         role AS (INSERT INTO role_versions(role,digest,pack) VALUES('old','old','{}') RETURNING role,digest),
         worker AS (INSERT INTO seats(id,team_id,principal_id,name,role,role_digest,mode,paused)
            SELECT $1,team.id,agent.id,'Old worker',role.role,role.digest,'replay',true FROM team,agent,role RETURNING id),
         host AS (INSERT INTO workspace_hosts VALUES($2,'simulated',1,300) RETURNING name)
         INSERT INTO workspaces(seat_id,host,retired_until) SELECT worker.id,host.name,now() FROM worker,host")
        .bind(seat).bind(HOST).execute(&pool).await.unwrap();
    let (store, admin, mut host, _, _) = fixture(&pool).await;
    assert_eq!(
        store
            .workspace_status(&admin, seat)
            .await
            .unwrap()
            .archive_cleanup
            .as_deref(),
        Some("manual")
    );
    assert!(host.prepare_archive().await.unwrap().is_none());
    assert!(store.restore_workspace(&admin, seat).await.is_err());
}
