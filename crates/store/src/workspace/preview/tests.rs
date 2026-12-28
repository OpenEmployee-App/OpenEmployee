use super::*;
use crate::{MIGRATOR, VmAction, WorkspaceProvider, local_access::EmployeeDeparture};
use sqlx::{PgPool, migrate::Migrator};

const HOST: &str = "preview-capacity";
const ORIGIN: &str = "preview.example.test";
const CONSOLE: &str = "console.example.test";

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn admin_inventory_tracks_only_current_viewers_without_exposing_the_service(pool: PgPool) {
    let f = Fixture::setup(pool).await;
    let list = || f.store.preview_directory(&f.admin, f.seat, None);
    assert!(matches!(
        f.store.preview_directory(&f.viewer, f.seat, None).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        f.store.preview_candidates(&f.viewer, f.seat, "").await,
        Err(Error::Denied)
    ));
    let page = list().await.unwrap();
    assert_eq!(page["items"][0]["viewers"].as_array().unwrap().len(), 2);
    assert!(matches!(
        f.store.workspace(&f.admin, f.seat).await,
        Err(Error::NotFound)
    ));
    let visit = f.entry(&f.viewer).await;
    let snapshot = list().await.unwrap();
    let rows = snapshot["items"][0]["viewers"].as_array().unwrap();
    assert_eq!(rows.iter().filter(|row| row["reserved"] == true).count(), 1);
    assert!(!snapshot.to_string().contains(&visit));
    assert!(!snapshot.to_string().contains("service.example.test"));
    f.store
        .remove_preview_viewer(&f.admin, f.service, f.viewer.id())
        .await
        .unwrap();
    let page = list().await.unwrap();
    let [only] = page["items"][0]["viewers"].as_array().unwrap().as_slice() else {
        panic!("expected one remaining viewer")
    };
    assert_eq!(only["id"], f.admin.id().to_string());
    assert_eq!(only["reserved"], false);
    f.store.revoke_preview(&f.admin, f.service).await.unwrap();
    assert_eq!(list().await.unwrap()["items"], json!([]));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn two_viewers_cannot_spend_the_same_day_allowance(pool: PgPool) {
    let f = Fixture::setup(pool.clone()).await;
    sqlx::query("UPDATE preview_services SET daily_viewer_seconds=1800 WHERE id=$1")
        .bind(f.service)
        .execute(&pool)
        .await
        .unwrap();
    let (left, right) = tokio::join!(
        f.store.launch_preview(&f.admin, f.service, CONSOLE),
        f.store.launch_preview(&f.viewer, f.service, CONSOLE)
    );
    let (owner, entry) = match (left, right) {
        (Ok(launch), Err(Error::Conflict(_))) => (&f.admin, launch),
        (Err(Error::Conflict(_)), Ok(launch)) => (&f.viewer, launch),
        _ => panic!("only one reservation should fit"),
    };
    assert!(matches!(
        f.store.launch_preview(owner, f.service, CONSOLE).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(
        f.store
            .workspace(&f.admin, f.seat)
            .await
            .unwrap()
            .active_leases,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM workspace_leases WHERE seat_id=$1")
            .bind(f.seat)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    // The rejected replacement must not close the previously granted visit.
    f.store
        .activate_preview(ORIGIN, entry.url.rsplit('/').next().unwrap())
        .await
        .unwrap();
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn midnight_visit_reservations_are_exact_and_all_or_nothing(pool: PgPool) {
    use chrono::{Duration, TimeZone, Utc};
    let f = Fixture::setup(pool.clone()).await;
    let day = Utc.with_ymd_and_hms(2028, 3, 1, 0, 0, 0).unwrap();
    let usage =
        || async {
            sqlx::query_as::<_,(chrono::NaiveDate, i64)>(
            "SELECT day,reserved_micros FROM preview_visit_days WHERE service_id=$1 ORDER BY day")
            .bind(f.service).fetch_all(&pool).await.unwrap()
        };
    let mut tx = pool.begin().await.unwrap();
    let start = day - Duration::microseconds(15_400_000);
    budget::charge(&mut tx, f.service, 30, start, start + Duration::seconds(30))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let saved = vec![
        (start.date_naive(), 15_400_000),
        (day.date_naive(), 14_600_000),
    ];
    assert_eq!(usage().await, saved);
    let mut tx = pool.begin().await.unwrap();
    // Fits on the first day, but not the second.
    assert!(matches!(
        budget::charge(
            &mut tx,
            f.service,
            30,
            day - Duration::seconds(1),
            day + Duration::seconds(29)
        )
        .await,
        Err(Error::Conflict(_))
    ));
    tx.rollback().await.unwrap();
    assert_eq!(usage().await, saved);
    let mut tx = pool.begin().await.unwrap();
    budget::charge(
        &mut tx,
        f.service,
        30,
        day - Duration::microseconds(14_600_000),
        day,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        usage().await,
        vec![
            (start.date_naive(), 30_000_000),
            (day.date_naive(), 14_600_000)
        ]
    );
}

struct Fixture {
    store: Store,
    admin: Human,
    viewer: Human,
    seat: Uuid,
    next: Uuid,
    service: Uuid,
}

impl Fixture {
    async fn setup(pool: PgPool) -> Self {
        Self::prepare(pool, false).await
    }
    async fn prepare(pool: PgPool, legacy: bool) -> Self {
        let store = Store { pool };
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let id = store.add_employee(&admin, "Viewer").await.unwrap().id;
        let token = store.employee_session(&admin, id).await.unwrap();
        let viewer = store.authenticate(&token).await.unwrap();
        let [seat, next, ..] = fixture.seats[..] else {
            unreachable!()
        };
        store
            .configure_workspace_host(HOST, WorkspaceProvider::Simulated, 1, 300)
            .await
            .unwrap();
        let service = if legacy {
            // Seed the old shape rather than running a modern registration
            // against a database which predates daily visit budgets.
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO preview_services(id,seat_id,host,label,endpoint,origin,authority,max_seconds)
                         VALUES ($1,$2,$3,'Design','https://service.example.test/site',$4,$5,1800)")
                .bind(id).bind(seat).bind(HOST).bind(format!("https://{ORIGIN}")).bind(ORIGIN)
                .execute(&store.pool).await.unwrap();
            sqlx::query("INSERT INTO preview_viewers VALUES ($1,$2),($1,$3)")
                .bind(id)
                .bind(admin.id())
                .bind(viewer.id())
                .execute(&store.pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO workspaces(seat_id,host) VALUES ($1,$2)")
                .bind(seat)
                .bind(HOST)
                .execute(&store.pool)
                .await
                .unwrap();
            id
        } else {
            store
                .add_preview_service(
                    &admin,
                    PreviewService {
                        seat,
                        host: HOST.into(),
                        label: "Design".into(),
                        endpoint: "https://service.example.test/site".into(),
                        preview_origin: format!("https://{ORIGIN}"),
                        console_origin: format!("https://{CONSOLE}"),
                        max_seconds: 1800,
                        daily_viewer_seconds: None,
                        viewers: BTreeSet::from([admin.id(), id]),
                    },
                )
                .await
                .unwrap()
        };
        Self {
            store,
            admin,
            viewer,
            seat,
            next,
            service,
        }
    }

    async fn entry(&self, who: &Human) -> String {
        let launch = self
            .store
            .launch_preview(who, self.service, CONSOLE)
            .await
            .unwrap();
        launch.url.rsplit('/').next().unwrap().into()
    }

    async fn viewer_cookie(&self) -> String {
        let entry = self.entry(&self.viewer).await;
        self.store.activate_preview(ORIGIN, &entry).await.unwrap()
    }

    async fn work(&self, seat: Uuid) -> Uuid {
        self.store
            .request_workspace(
                &self.admin,
                seat,
                WorkspaceRequest {
                    host: HOST.into(),
                    purpose: WorkspacePurpose::Code,
                    seconds: 600,
                },
            )
            .await
            .unwrap()
            .id
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_revoked_preview_origin_cannot_be_reassigned_to_another_seat(pool: PgPool) {
    let f = Fixture::setup(pool).await;
    f.store.revoke_preview(&f.admin, f.service).await.unwrap();
    let result = f
        .store
        .add_preview_service(
            &f.admin,
            PreviewService {
                seat: f.next,
                host: HOST.into(),
                label: "Replacement".into(),
                endpoint: "https://another.example.test/site".into(),
                preview_origin: format!("https://{ORIGIN}/"),
                console_origin: format!("https://{CONSOLE}"),
                max_seconds: 600,
                daily_viewer_seconds: None,
                viewers: BTreeSet::from([f.viewer.id()]),
            },
        )
        .await;
    assert!(matches!(result, Err(Error::Conflict(_))));
    assert!(
        f.store
            .launch_preview(&f.viewer, f.service, CONSOLE)
            .await
            .is_err()
    );
    assert!(f.store.workspace(&f.admin, f.next).await.is_err());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn remove_only_the_selected_viewer_even_before_their_visit_starts(pool: PgPool) {
    let f = Fixture::setup(pool.clone()).await;
    let entry = f.entry(&f.viewer).await;
    let other = f.entry(&f.admin).await;
    let remove = || {
        f.store
            .remove_preview_viewer(&f.admin, f.service, f.viewer.id())
    };
    remove().await.unwrap();
    assert!(matches!(remove().await, Err(Error::NotFound)));
    assert!(matches!(
        f.store.activate_preview(ORIGIN, &entry).await,
        Err(Error::NotFound)
    ));
    f.store.activate_preview(ORIGIN, &other).await.unwrap();
    assert_eq!(
        f.store
            .workspace(&f.admin, f.seat)
            .await
            .unwrap()
            .active_leases,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM history WHERE event='preview.viewer_removed' AND actor_id=$1
         AND detail->>'service_id'=$2 AND detail->>'viewer_id'=$3"
        )
        .bind(f.admin.id())
        .bind(f.service.to_string())
        .bind(f.viewer.id().to_string())
        .fetch_one(&pool)
        .await
        .unwrap(),
        1
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn replacing_an_active_visit_during_boot_preserves_only_current_demand(pool: PgPool) {
    let f = Fixture::setup(pool).await;
    let mut controller = f
        .store
        .workspace_controller(HOST, WorkspaceProvider::Simulated)
        .await
        .unwrap();
    let old = f.entry(&f.viewer).await;
    let boot = controller.next().await.unwrap().unwrap();
    let new = f.entry(&f.viewer).await;
    assert!(f.store.activate_preview(ORIGIN, &old).await.is_err());
    controller.finish(&boot, true).await.unwrap();
    assert!(controller.next().await.unwrap().is_none());
    let active = f.store.workspace(&f.admin, f.seat).await.unwrap();
    assert_eq!(active.state, "running");
    assert_eq!(active.active_leases, 1);
    f.store.activate_preview(ORIGIN, &new).await.unwrap();
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn resuming_before_the_controller_reconnects_does_not_replay_preview_demand(pool: PgPool) {
    let f = Fixture::setup(pool).await;
    let cookie = f.viewer_cookie().await;
    let entry = f.entry(&f.admin).await;
    f.store.pause_seat(&f.admin, f.seat, true).await.unwrap();
    f.store.pause_seat(&f.admin, f.seat, false).await.unwrap();
    let mut controller = f
        .store
        .workspace_controller(HOST, WorkspaceProvider::Simulated)
        .await
        .unwrap();
    assert!(
        controller.next().await.unwrap().is_none(),
        "old preview woke a resumed seat"
    );
    assert!(f.store.preview_access(ORIGIN, &cookie).await.is_err());
    assert!(f.store.activate_preview(ORIGIN, &entry).await.is_err());
    assert!(
        f.store
            .workspace_status(&f.admin, f.seat)
            .await
            .unwrap()
            .purposes
            .is_empty()
    );
    f.viewer_cookie().await;
    let fresh = controller.next().await.unwrap().unwrap();
    assert_eq!((fresh.seat_id, fresh.action), (f.seat, VmAction::Start));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn departing_viewer_releases_capacity_without_evicting_active_work(pool: PgPool) {
    let f = Fixture::setup(pool).await;
    let mut controller = f
        .store
        .workspace_controller(HOST, WorkspaceProvider::Simulated)
        .await
        .unwrap();
    let cookie = f.viewer_cookie().await;
    let start = controller.next().await.unwrap().unwrap();
    controller.finish(&start, true).await.unwrap();
    let active = f.work(f.seat).await;
    f.work(f.next).await;
    assert!(controller.next().await.unwrap().is_none());
    assert!(
        f.store
            .workspace_status(&f.admin, f.next)
            .await
            .unwrap()
            .waiting_for_capacity
    );

    let revision =
        sqlx::query_scalar("SELECT revision FROM local_employee_accounts WHERE principal_id=$1")
            .bind(f.viewer.id())
            .fetch_one(&f.store.pool)
            .await
            .unwrap();
    f.store
        .close_local_employee(
            &f.admin,
            f.viewer.id(),
            EmployeeDeparture {
                expected_revision: revision,
                confirm_name: "Viewer".into(),
            },
        )
        .await
        .unwrap();
    assert!(f.store.preview_access(ORIGIN, &cookie).await.is_err());
    assert!(
        controller.next().await.unwrap().is_none(),
        "code is still running"
    );
    let purposes = f
        .store
        .workspace_status(&f.admin, f.seat)
        .await
        .unwrap()
        .purposes;
    f.store
        .release_workspace(&f.admin, f.seat, active)
        .await
        .unwrap();
    let stop = controller
        .next()
        .await
        .unwrap()
        .expect("departed viewer blocked waiting work");
    assert_eq!((stop.seat_id, stop.action), (f.seat, VmAction::Stop));
    assert_eq!(purposes, ["code"]);
    controller.finish(&stop, true).await.unwrap();
    let next = controller.next().await.unwrap().unwrap();
    assert_eq!((next.seat_id, next.action), (f.next, VmAction::Start));
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn upgrade_retires_stale_preview_demand_and_preserves_live_viewers(pool: PgPool) {
    let previous = Migrator {
        migrations: MIGRATOR
            .iter()
            .filter(|m| m.version <= 120)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    previous.run(&pool).await.unwrap();
    let f = Fixture::prepare(pool.clone(), true).await;
    let cookie = token();
    let entry = token();
    sqlx::query(
        "WITH granted AS (
        INSERT INTO workspace_leases(id,seat_id,actor_id,purpose,expires_at)
        SELECT gen_random_uuid(),$1,actor_id,'viewer',clock_timestamp()+interval '30 minutes'
        FROM preview_viewers WHERE service_id=$2 RETURNING id,actor_id)
        INSERT INTO preview_sessions(id,service_id,actor_id,lease_id,cookie_hash,entry_hash)
        SELECT gen_random_uuid(),$2,actor_id,id,CASE WHEN actor_id=$3 THEN $4 END,
               CASE WHEN actor_id<>$3 THEN $5 END FROM granted",
    )
    .bind(f.seat)
    .bind(f.service)
    .bind(f.viewer.id())
    .bind(digest(&cookie).unwrap())
    .bind(digest(&entry).unwrap())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
        .bind(f.viewer.id())
        .execute(&pool)
        .await
        .unwrap();
    let outstanding = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM workspace_leases WHERE seat_id=$1 AND closed_at IS NULL",
        )
        .bind(f.seat)
        .fetch_one(&pool)
    };
    assert_eq!(outstanding().await.unwrap(), 2);
    MIGRATOR.run(&pool).await.unwrap();
    assert_eq!(outstanding().await.unwrap(), 1);
    assert_eq!(
        f.store
            .workspace(&f.admin, f.seat)
            .await
            .unwrap()
            .active_leases,
        1
    );
    sqlx::query("UPDATE principals SET enabled=true WHERE id=$1")
        .bind(f.viewer.id())
        .execute(&pool)
        .await
        .unwrap();
    assert!(f.store.preview_access(ORIGIN, &cookie).await.is_err());
    f.store.activate_preview(ORIGIN, &entry).await.unwrap();
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn restored_viewer_and_policy_permissions_require_new_visits(pool: PgPool) {
    let f = Fixture::setup(pool.clone()).await;
    let cookie = f.viewer_cookie().await;
    let entry = f.entry(&f.admin).await;
    sqlx::query("DELETE FROM preview_viewers WHERE actor_id=$1 AND service_id=$2")
        .bind(f.viewer.id())
        .bind(f.service)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO preview_viewers(actor_id,service_id) VALUES($1,$2)")
        .bind(f.viewer.id())
        .bind(f.service)
        .execute(&pool)
        .await
        .unwrap();
    assert!(f.store.preview_access(ORIGIN, &cookie).await.is_err());
    assert_eq!(
        f.store
            .workspace(&f.admin, f.seat)
            .await
            .unwrap()
            .active_leases,
        1
    );
    for (revision, rules) in [
        (1_i64, json!({"deny_capabilities":["workspace.preview"]})),
        (2, json!({})),
    ] {
        sqlx::query(
            "INSERT INTO company_control_versions(revision,rules,created_by) VALUES ($1,$2,$3)",
        )
        .bind(revision)
        .bind(rules)
        .bind(f.admin.id())
        .execute(&pool)
        .await
        .unwrap();
    }
    assert!(f.store.activate_preview(ORIGIN, &entry).await.is_err());
    assert_eq!(
        f.store
            .workspace(&f.admin, f.seat)
            .await
            .unwrap()
            .active_leases,
        0
    );
    f.viewer_cookie().await;
}
