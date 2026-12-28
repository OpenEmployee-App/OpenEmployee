use super::*;
use openemployee_store::{Draft, PublishAudience};
use std::{fs::OpenOptions, io::Write, os::unix::fs::symlink};

struct FixtureDisk(PathBuf);

impl FixtureDisk {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("oe-disposal-{}", Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn driver(&self) -> Driver {
        Driver::Simulated {
            root: self.0.clone(),
        }
    }
    fn seat(&self, seat: Uuid) -> PathBuf {
        self.0.join(seat.simple().to_string())
    }
    fn disk(&self, seat: Uuid) -> PathBuf {
        self.seat(seat).join("simulation.disk")
    }
    async fn step(&self, host: &mut WorkspaceController) -> Uuid {
        let step = host.next().await.unwrap().unwrap();
        assert!(self.driver().apply(&step).await.unwrap());
        host.finish(&step, true).await.unwrap();
        step.seat_id
    }
}

impl Drop for FixtureDisk {
    fn drop(&mut self) {
        // This directory is created exclusively by this test.
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn archive_cleanup_keeps_other_seats_published_files_and_history(pool: PgPool) {
    let (store, admin, mut host, seat, other) = fixture(&pool).await;
    let root = FixtureDisk::new();
    let task = store
        .submit(&admin, seat, "Share report", json!({}), "report")
        .await
        .unwrap();
    let revision = store
        .save_artifact(
            &admin,
            Draft {
                task: task.id,
                label: "Report".into(),
                prior: None,
                days: 30,
            },
            &"a".repeat(64),
            43,
        )
        .await
        .unwrap();
    store
        .publish_artifact(&admin, revision.id, PublishAudience::Team)
        .await
        .unwrap();
    store
        .close_manually(&admin, task.id, task.revision, "Delivered")
        .await
        .unwrap();
    for id in [seat, other] {
        store
            .request_workspace(&admin, id, request())
            .await
            .unwrap();
        assert_eq!(root.step(&mut host).await, id);
        OpenOptions::new()
            .append(true)
            .open(root.disk(id))
            .unwrap()
            .write_all(b"private checkpoint")
            .unwrap();
    }
    let untouched = std::fs::read(root.disk(other)).unwrap();
    store.retire_workspace(&admin, seat, 30).await.unwrap();
    assert_eq!(root.step(&mut host).await, seat);
    assert!(host.prepare_archive().await.unwrap().is_none());
    let first = std::fs::read(root.disk(seat)).unwrap();
    store.restore_workspace(&admin, seat).await.unwrap();
    store.pause_seat(&admin, seat, false).await.unwrap();
    store
        .request_workspace(&admin, seat, request())
        .await
        .unwrap();
    assert_eq!(root.step(&mut host).await, seat);
    assert_eq!(std::fs::read(root.disk(seat)).unwrap(), first);
    store.retire_workspace(&admin, seat, 3).await.unwrap();
    assert_eq!(root.step(&mut host).await, seat);
    expire(&pool, seat).await;
    drop(host);
    tokio::time::timeout(Duration::from_secs(10), async {
        while store
            .workspace_status(&admin, seat)
            .await
            .unwrap()
            .controller_connected
            == Some(true)
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    run(
        &store,
        HOST,
        Backend::Simulated,
        2,
        300,
        root.driver(),
        true,
    )
    .await
    .unwrap();
    let status = store.workspace_status(&admin, seat).await.unwrap();
    assert_eq!(status.archive_cleanup.as_deref(), Some("disposed"));
    assert!(status.paused && status.disabled);
    assert!(!root.disk(seat).exists());
    assert!(root.seat(seat).join("disposal.receipt").is_file());
    assert_eq!(std::fs::read(root.disk(other)).unwrap(), untouched);
    assert!(root.seat(other).join("powered").is_file());
    assert!(store.restore_workspace(&admin, seat).await.is_err());
    let file = store
        .artifact_for_download(&admin, revision.id)
        .await
        .unwrap();
    assert_eq!(file.audience, "team");
    assert_eq!(file.sha256, "a".repeat(64));
    assert_eq!(
        store.detail(&admin, task.id).await.unwrap().task.state,
        "closed"
    );
    let events:Vec<String>=sqlx::query_scalar("SELECT event FROM history WHERE detail->>'seat_id'=$1 AND event IN ('workspace.retired','workspace.restored_paused','workspace.archive_disposal') ORDER BY seq")
        .bind(seat.to_string()).fetch_all(&pool).await.unwrap();
    assert_eq!(
        events,
        [
            "workspace.retired",
            "workspace.restored_paused",
            "workspace.retired",
            "workspace.archive_disposal"
        ]
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn archive_cleanup_resumes_after_a_lost_database_receipt(pool: PgPool) {
    let (store, admin, mut host, seat, _) = fixture(&pool).await;
    let root = FixtureDisk::new();
    store
        .request_workspace(&admin, seat, request())
        .await
        .unwrap();
    root.step(&mut host).await;
    store.retire_workspace(&admin, seat, 1).await.unwrap();
    root.step(&mut host).await;
    expire(&pool, seat).await;
    let old = host.prepare_archive().await.unwrap().unwrap();
    // Abort only the disposal receipt after the provider has finished.
    sqlx::raw_sql(
        "CREATE FUNCTION refuse_receipt() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'fault after unlink'; END $$;
        CREATE TRIGGER refuse_disposal BEFORE UPDATE ON workspace_archive_disposals
        FOR EACH ROW WHEN (NEW.state='disposed') EXECUTE FUNCTION refuse_receipt();",
    )
    .execute(&pool)
    .await
    .unwrap();
    let dispose = |id, disk, archive| simulation::dispose(&root.0, id, disk, archive).is_ok();
    assert!(host.apply_archive(&old, dispose).await.is_err());
    assert!(!root.disk(seat).exists());
    let receipt = std::fs::read(root.seat(seat).join("disposal.receipt")).unwrap();
    assert_eq!(
        store
            .workspace_status(&admin, seat)
            .await
            .unwrap()
            .archive_cleanup
            .as_deref(),
        Some("pending")
    );
    sqlx::query("DROP TRIGGER refuse_disposal ON workspace_archive_disposals")
        .execute(&pool)
        .await
        .unwrap();
    drop(host);
    let mut host = power::reconnect(&store, HOST, WorkspaceProvider::Simulated).await;
    let retry = host.prepare_archive().await.unwrap().unwrap();
    assert!(host.apply_archive(&retry, dispose).await.unwrap());
    assert!(host.prepare_archive().await.unwrap().is_none());
    assert!(
        host.apply_archive(&retry, |_, _, _| panic!("duplicate removal"))
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read(root.seat(seat).join("disposal.receipt")).unwrap(),
        receipt
    );
}

#[test]
fn archive_cleanup_refuses_unowned_or_ambiguous_contents() {
    let root = FixtureDisk::new();
    let (seat, disk, archive) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let mut step = WorkspaceTransition {
        seat_id: seat,
        action: VmAction::Start,
        generation: 1,
        windows_target: None,
        simulation_disk: Some(disk),
    };
    simulation::transition(&root.0, &step).unwrap();
    let dispose = || simulation::dispose(&root.0, seat, disk, archive);
    assert!(dispose().is_err(), "running machine");
    step.action = VmAction::Stop;
    step.generation = 2;
    simulation::transition(&root.0, &step).unwrap();
    let owned = root.disk(seat);
    let bytes = std::fs::read(&owned).unwrap();
    assert!(simulation::dispose(&root.0, seat, Uuid::new_v4(), archive).is_err());
    let unknown = root.seat(seat).join("monthly");
    std::fs::write(&unknown, b"retain checkpoint").unwrap();
    assert!(dispose().is_err());
    assert_eq!(std::fs::read(&unknown).unwrap(), b"retain checkpoint");
    assert_eq!(std::fs::read(&owned).unwrap(), bytes);
    std::fs::remove_file(unknown).unwrap();
    let other = root.0.join("unrelated");
    std::fs::hard_link(&owned, &other).unwrap();
    assert!(dispose().is_err());
    std::fs::remove_file(&owned).unwrap();
    assert!(dispose().is_err(), "missing without proof");
    symlink(&other, &owned).unwrap();
    assert!(dispose().is_err());
    assert_eq!(std::fs::read(&other).unwrap(), bytes);
    assert!(!root.seat(seat).join("disposal.receipt").exists());
    let alias = root.0.join("alias");
    symlink(&root.0, &alias).unwrap();
    assert!(simulation::dispose(&alias, seat, disk, archive).is_err());
}

#[test]
fn legacy_power_marker_cannot_become_a_managed_archive() {
    let root = FixtureDisk::new();
    let seat = Uuid::new_v4();
    std::fs::create_dir(root.seat(seat)).unwrap();
    let checkpoint = root.seat(seat).join("monthly");
    std::fs::write(&checkpoint, b"legacy fixture").unwrap();
    let power = root.seat(seat).join("powered");
    std::fs::write(&power, b"3").unwrap();
    let mut step = WorkspaceTransition {
        seat_id: seat,
        action: VmAction::Stop,
        generation: 4,
        windows_target: None,
        simulation_disk: None,
    };
    assert!(simulation::transition(&root.0, &step).unwrap());
    assert!(!power.exists());
    step.generation = 5;
    step.action = VmAction::Start;
    assert!(simulation::transition(&root.0, &step).unwrap());
    assert_eq!(std::fs::read(&power).unwrap(), b"5");
    step.simulation_disk = Some(Uuid::new_v4());
    assert!(simulation::transition(&root.0, &step).is_err());
    assert!(!root.disk(seat).exists());
    assert_eq!(std::fs::read(checkpoint).unwrap(), b"legacy fixture");
}
