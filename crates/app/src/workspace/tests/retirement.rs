use super::*;
use axum::http::StatusCode;
use chrono::{Duration as TimeDelta, Utc};
use openemployee_store::Error;
use serde_json::json;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn retirement_ends_workspace_grants_even_after_restoring_an_older_archive(pool: PgPool) {
    use openemployee_store::{WindowsBinding, WorkspaceCodeGrant};
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let (seat, desktop) = (fixture.seats[0], fixture.seats[1]);
    store
        .configure_workspace_host(HOST, WorkspaceProvider::Libvirt, 1, 300)
        .await
        .unwrap();
    store
        .configure_workspace_host("win", WorkspaceProvider::WindowsAttached, 1, 0)
        .await
        .unwrap();
    let grant = || WorkspaceCodeGrant {
        host: HOST.into(),
        enabled: true,
    };
    let binding = || WindowsBinding {
        host: "win".into(),
        target: "accounting".into(),
        enabled: true,
    };
    store
        .grant_workspace_code(&admin, seat, grant())
        .await
        .unwrap();
    store
        .grant_workspace_browser(&admin, seat, grant())
        .await
        .unwrap();
    store
        .bind_windows(&admin, desktop, binding())
        .await
        .unwrap();
    let grants = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM workspace_task_grants WHERE seat_id IN ($1,$2)",
        )
        .bind(seat)
        .bind(desktop)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(grants().await, 3);
    store.retire_workspace(&admin, seat, 30).await.unwrap();
    store.retire_workspace(&admin, desktop, 3).await.unwrap();
    assert_eq!(grants().await, 0);
    assert!(matches!(
        store.grant_workspace_code(&admin, seat, grant()).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store.grant_workspace_browser(&admin, seat, grant()).await,
        Err(Error::Conflict(_))
    ));
    let desktop_allowed = || async {
        sqlx::query_scalar::<_, bool>("SELECT enabled FROM windows_bindings WHERE seat_id=$1")
            .bind(desktop)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    assert!(!desktop_allowed().await);

    // Earlier builds disabled the seat but preserved host grants and routes.
    sqlx::query("INSERT INTO workspace_task_grants VALUES ($1,$2,'code'),($3,'win','desktop')")
        .bind(seat)
        .bind(HOST)
        .bind(desktop)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE windows_bindings SET enabled=true WHERE seat_id=$1")
        .bind(desktop)
        .execute(&pool)
        .await
        .unwrap();
    for id in [seat, desktop] {
        store.restore_workspace(&admin, id).await.unwrap();
        assert!(store.workspace_status(&admin, id).await.unwrap().paused);
        store.pause_seat(&admin, id, false).await.unwrap();
    }
    assert_eq!(grants().await, 0);
    assert!(!desktop_allowed().await);
    store
        .grant_workspace_code(&admin, seat, grant())
        .await
        .unwrap();
    store
        .bind_windows(&admin, desktop, binding())
        .await
        .unwrap();
    assert_eq!(grants().await, 2);
    assert!(desktop_allowed().await);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn retirement_and_restore_require_admin_access_through_the_final_write(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let (active, retired) = (fixture.seats[0], fixture.seats[1]);
    store.retire_workspace(&admin, retired, 30).await.unwrap();
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE history IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET expires_at=clock_timestamp()+interval '2 seconds' WHERE principal_id=$1")
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    let expire = async {
        // Both actions must reach the journal before the test allows the
        // transaction to finish. The initial permission check already passed.
        tokio::time::timeout(std::time::Duration::from_secs(8), async {
            loop {
                let (waiting, expired): (i64, bool) = sqlx::query_as(
                    "SELECT count(*), (SELECT bool_and(expires_at<=clock_timestamp())
                       FROM sessions WHERE principal_id=$2)
                     FROM pg_stat_activity WHERE datname=current_database()
                       AND $1=ANY(pg_blocking_pids(pid))",
                )
                .bind(pid)
                .bind(admin.id())
                .fetch_one(&pool)
                .await
                .unwrap();
                if waiting == 2 && expired {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        blocker.commit().await.unwrap();
    };
    let (archive, restore, ()) = tokio::join!(
        store.retire_workspace(&admin, active, 30),
        store.restore_workspace(&admin, retired),
        expire
    );
    assert!(matches!(archive, Err(Error::Denied)), "{archive:?}");
    assert!(matches!(restore, Err(Error::Denied)), "{restore:?}");
    let enabled: Vec<Uuid> = sqlx::query_scalar(
        "SELECT s.id FROM seats s JOIN principals p ON p.id=s.principal_id
         WHERE p.enabled AND s.id IN ($1,$2)",
    )
    .bind(active)
    .bind(retired)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(enabled, [active]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn archive_and_restore_an_api_employee_without_a_host(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let key = &fixture.admin_token;
    let admin = store.authenticate(key).await.unwrap();
    let seat = fixture.seats[0];
    let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let owner = store.add_employee(&admin, "Team owner").await.unwrap();
    store
        .add_membership(&admin, owner.id, team, "owner")
        .await
        .unwrap();
    let token = store.employee_session(&admin, owner.id).await.unwrap();
    let app = crate::api::router(store.clone(), None, crate::artifacts::Artifacts(None));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/v1/workspaces/{seat}",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = |action: &str, actor: &str| {
        http.post(format!("{url}/{action}"))
            .bearer_auth(actor)
            .json(&json!({}))
            .send()
    };
    let row = || async {
        store
            .directory(&admin)
            .await
            .unwrap()
            .into_iter()
            .find(|s| s.id == seat)
            .unwrap()
    };
    let initial = row().await;
    assert!(initial.retired_until.is_none());
    assert_eq!(initial.retirement_revision, initial.control_revision);
    let team_owner = store.authenticate(&token).await.unwrap();
    assert!(
        store
            .directory(&team_owner)
            .await
            .unwrap()
            .iter()
            .all(|s| s.retirement_revision.is_none() && s.retired_until.is_none())
    );
    let review = |action: &str, id: Uuid, name: &str, rev: i64| {
        http.post(format!("{url}/{action}"))
            .bearer_auth(key)
            .json(&json!({"review":{"seat_id":id,"confirm_name":name,"expected_revision":rev}}))
            .send()
    };
    let expected = initial.control_revision.unwrap();
    for wrong in [
        review("archive", fixture.seats[1], &initial.name, expected),
        review("archive", seat, "An old name", expected),
        review("archive", seat, &initial.name, expected - 1),
    ] {
        assert_eq!(wrong.await.unwrap().status(), StatusCode::CONFLICT);
    }
    let task = store
        .submit(&admin, seat, "Check remittance", json!({}), "archive")
        .await
        .unwrap();
    let promise = store
        .create_commitment(
            &admin,
            task.id,
            "Send payment status",
            Utc::now() + TimeDelta::days(2),
        )
        .await
        .unwrap();
    let old = store.claim().await.unwrap().unwrap();
    assert_eq!(
        post("archive", &token).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        review("archive", seat, &initial.name, expected)
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    let archived = store.workspace_status(&admin, seat).await.unwrap();
    let retired = row().await;
    assert_eq!(retired.retired_until, archived.retired_until);
    let restore_revision = retired.retirement_revision.unwrap();
    assert_ne!(restore_revision, expected);
    assert!(retired.control_revision.is_none());
    assert_eq!(
        review("restore", seat, &initial.name, expected)
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        http.post(format!("{url}/restore"))
            .bearer_auth(key)
            .body(r#"{"review":{"seat_id":"invalid"}}"#)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert!(archived.disabled && archived.paused && archived.provider.is_none());
    let left = archived.retired_until.unwrap() - archived.observed_at;
    assert!((TimeDelta::days(30) - TimeDelta::minutes(1)..=TimeDelta::days(30)).contains(&left));
    assert_eq!(
        post("archive", key).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert!(store.pause_seat(&admin, seat, false).await.is_err());
    assert_eq!(store.sweep_expired().await.unwrap(), 1);
    assert!(store.claim().await.unwrap().is_none());
    assert_eq!(
        post("restore", &token).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post("restore", key).await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    let restored = store.workspace_status(&admin, seat).await.unwrap();
    assert_ne!(row().await.retirement_revision, Some(restore_revision));
    assert!(!restored.disabled && restored.paused && restored.retired_until.is_none());
    assert!(restored.provider.is_none() && restored.state.is_none());
    assert!(store.claim().await.unwrap().is_none());
    let open = store.commitments(&admin).await.unwrap().remove(0);
    assert_eq!(
        (open.id, open.seat_id, open.state.as_str()),
        (promise.id, seat, "planned")
    );
    store.pause_seat(&admin, seat, false).await.unwrap();
    let current = store.claim().await.unwrap().unwrap();
    assert_eq!(current.task_id(), task.id);
    assert!(matches!(
        store.hold(&old, "unusable_model_response").await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store.workspace(&admin, seat).await,
        Err(Error::NotFound)
    ));
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_racing_first_wake_cannot_keep_a_retired_employee_running(pool: PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    store
        .configure_workspace_host(HOST, WorkspaceProvider::Simulated, 1, 300)
        .await
        .unwrap();
    let (wake, archive) = tokio::join!(
        store.request_workspace(&admin, seat, request()),
        store.retire_workspace(&admin, seat, 30),
    );
    archive.unwrap();
    // Either a new reservation was closed or the request saw retirement.
    assert!(matches!(wake, Ok(_) | Err(Error::Conflict(_))));
    let archived = store.workspace_status(&admin, seat).await.unwrap();
    assert!(archived.paused && archived.disabled && archived.purposes.is_empty());
    assert!(archived.retired_until.is_some());
    assert!(
        store
            .request_workspace(&admin, seat, request())
            .await
            .is_err()
    );
    let mut controller = store
        .workspace_controller(HOST, WorkspaceProvider::Simulated)
        .await
        .unwrap();
    assert!(controller.next().await.unwrap().is_none());
    store.restore_workspace(&admin, seat).await.unwrap();
    assert!(
        store
            .request_workspace(&admin, seat, request())
            .await
            .is_err()
    );
    store.pause_seat(&admin, seat, false).await.unwrap();
    assert!(controller.next().await.unwrap().is_none());
    store
        .request_workspace(&admin, seat, request())
        .await
        .unwrap();
    assert_eq!(
        controller.next().await.unwrap().unwrap().action,
        VmAction::Start
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn only_a_current_archive_permits_restoring_a_disabled_employee(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    store.pause_seat(&admin, seat, true).await.unwrap();
    store.retire_workspace(&admin, seat, 1).await.unwrap();
    store
        .configure_workspace_host("win", WorkspaceProvider::WindowsAttached, 1, 0)
        .await
        .unwrap();
    let bind = || {
        store.bind_windows(
            &admin,
            seat,
            openemployee_store::WindowsBinding {
                host: "win".into(),
                target: "office".into(),
                enabled: true,
            },
        )
    };
    assert!(matches!(bind().await, Err(Error::Conflict(_))));
    store.restore_workspace(&admin, seat).await.unwrap();
    assert!(store.workspace_status(&admin, seat).await.unwrap().paused);
    store.retire_workspace(&admin, seat, 1).await.unwrap();
    sqlx::query("UPDATE seats SET unbound_archive_until=clock_timestamp() WHERE id=$1")
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        store.restore_workspace(&admin, seat).await,
        Err(Error::Conflict(_))
    ));
    let disabled = fixture.seats[1];
    sqlx::query(
        "UPDATE principals SET enabled=false WHERE id=(SELECT principal_id FROM seats WHERE id=$1)",
    )
    .bind(disabled)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        store.restore_workspace(&admin, disabled).await,
        Err(Error::Conflict(_))
    ));
    for id in [seat, disabled] {
        assert!(store.workspace_status(&admin, id).await.unwrap().disabled);
        let row = store
            .directory(&admin)
            .await
            .unwrap()
            .into_iter()
            .find(|s| s.id == id)
            .unwrap();
        assert!(row.retirement_revision.is_none());
        assert_eq!(row.retired_until.is_some(), id == seat);
    }
}
