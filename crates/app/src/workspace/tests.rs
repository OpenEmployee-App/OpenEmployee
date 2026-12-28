use super::*;
use openemployee_store::{WorkspacePurpose, WorkspaceRequest};
use sqlx::PgPool;
use std::time::Instant;
use uuid::Uuid;

const HOST: &str = "fixture-linux";

mod closure;
mod disposal;
mod power;
mod retirement;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn computer_status_is_an_owner_snapshot_not_a_wake_or_a_lease(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let [first, other, ..] = fixture.seats[..] else {
        panic!("expected two fixture workers");
    };
    let owner = store.add_employee(&admin, "Computer owner").await.unwrap();
    let token = store.employee_session(&admin, owner.id).await.unwrap();
    let who = store.authenticate(&token).await.unwrap();
    let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(first)
        .fetch_one(&pool)
        .await
        .unwrap();
    store
        .add_membership(&admin, owner.id, team, "owner")
        .await
        .unwrap();
    assert!(
        store
            .directory(&who)
            .await
            .unwrap()
            .iter()
            .any(|s| s.id == first && s.can_inspect_workspace)
    );
    let empty = store.workspace_status(&who, first).await.unwrap();
    assert!(empty.state.is_none() && empty.controller_connected.is_none());
    assert!(store.workspace(&admin, first).await.is_err());
    store
        .configure_workspace_host(HOST, WorkspaceProvider::Simulated, 1, 76)
        .await
        .unwrap();
    let lease = store
        .request_workspace(&admin, first, request())
        .await
        .unwrap();
    let offline = store.workspace_status(&who, first).await.unwrap();
    assert_eq!(offline.controller_connected, Some(false));
    assert!(!offline.waiting_for_capacity);
    let mut controller = store
        .workspace_controller(HOST, WorkspaceProvider::Simulated)
        .await
        .unwrap();
    let wake = controller.next().await.unwrap().unwrap();
    controller.finish(&wake, false).await.unwrap();
    let failed = store.workspace_status(&who, first).await.unwrap();
    assert!(failed.retry_after.unwrap() > failed.observed_at);
    assert_eq!(failed.controller_connected, Some(true));
    controller.finish(&wake, true).await.unwrap();
    let live = store.workspace_status(&who, first).await.unwrap();
    assert_eq!(live.purposes, ["code"]);
    assert_eq!(live.provider.as_deref(), Some("simulated"));
    assert_eq!(live.state.as_deref(), Some("running"));
    assert!(live.retry_after.is_none());
    let pending = store
        .request_workspace(&admin, other, request())
        .await
        .unwrap();
    assert!(
        store
            .workspace_status(&admin, other)
            .await
            .unwrap()
            .waiting_for_capacity
    );
    store
        .release_workspace(&admin, other, pending.id)
        .await
        .unwrap();
    assert!(
        !store
            .workspace_status(&admin, other)
            .await
            .unwrap()
            .waiting_for_capacity
    );
    store
        .release_workspace(&admin, first, lease.id)
        .await
        .unwrap();
    assert!(controller.next().await.unwrap().is_none());
    let idle = store.workspace_status(&who, first).await.unwrap();
    assert_eq!(idle.warm_seconds, Some(76));
    assert!(idle.idle_until.unwrap() > idle.observed_at && idle.purposes.is_empty());
    store
        .add_membership(&admin, owner.id, team, "reviewer")
        .await
        .unwrap();
    assert!(
        !store
            .directory(&who)
            .await
            .unwrap()
            .iter()
            .any(|s| s.id == first && s.can_inspect_workspace)
    );
    assert!(matches!(
        store.workspace_status(&who, first).await,
        Err(openemployee_store::Error::NotFound)
    ));
    let records: i64 = sqlx::query_scalar("SELECT count(*) FROM history WHERE actor_id=$1 AND event='workspace.inspected' AND detail->>'view'='status'")
        .bind(owner.id).fetch_one(&pool).await.unwrap();
    assert_eq!(records, 5);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn engineering_wakes_resume_from_pinned_projects_and_fence_revocations(pool: PgPool) {
    use openemployee_domain::guest::CodingAgent;
    use openemployee_store::{AssignProject, WorkspaceCodeGrant};
    use serde_json::json;
    let (store, admin, seat) = workspace_fixture(
        pool.clone(),
        "http://127.0.0.1:1",
        &["workspace.code", "workspace.develop"],
    )
    .await;
    let person = store
        .add_employee(&admin, "Unassigned employee")
        .await
        .unwrap();
    let token = store.employee_session(&admin, person.id).await.unwrap();
    let other = store.authenticate(&token).await.unwrap();
    let task = store
        .submit(&admin, seat, "Fix export rounding", json!({}), "dev")
        .await
        .unwrap();
    let config = || AssignProject {
        revision: task.revision,
        bundle_sha256: "c".repeat(64),
        base_commit: "d".repeat(40),
        branch: "worker/fix-19".into(),
        agent: CodingAgent::Native,
        max_commands: 2,
    };
    assert!(
        store
            .assign_project(&admin, task.id, config())
            .await
            .is_err()
    );
    store
        .grant_workspace_code(
            &admin,
            seat,
            WorkspaceCodeGrant {
                host: HOST.into(),
                enabled: true,
            },
        )
        .await
        .unwrap();
    assert!(
        store
            .assign_project(&other, task.id, config())
            .await
            .is_err()
    );
    let project = store
        .assign_project(&admin, task.id, config())
        .await
        .unwrap()
        .project
        .0;
    for enabled in [false, true] {
        store
            .grant_workspace_code(
                &admin,
                seat,
                WorkspaceCodeGrant {
                    host: HOST.into(),
                    enabled,
                },
            )
            .await
            .unwrap();
    }
    assert!(store.project(&admin, task.id).await.is_err());
    let previous = project.id;
    let project = store
        .assign_project(&admin, task.id, config())
        .await
        .unwrap()
        .project
        .0;
    assert_ne!(project.id, previous);
    assert!(store.project(&other, task.id).await.is_err());
    assert!(
        store
            .assign_project(&admin, task.id, config())
            .await
            .is_err()
    );
    let mut controller = store
        .workspace_controller(HOST, WorkspaceProvider::Libvirt)
        .await
        .unwrap();
    assert!(controller.next().await.unwrap().is_none());
    let lease = store.claim_live().await.unwrap().unwrap();
    assert!(
        store
            .submit_development(&lease, Uuid::new_v4(), "git status")
            .await
            .is_err()
    );
    store
        .submit_development(&lease, project.id, "git status")
        .await
        .unwrap();
    let boot = controller.next().await.unwrap().unwrap();
    assert_eq!(boot.action, VmAction::Start);
    controller.finish(&boot, true).await.unwrap();
    let job = controller.claim_code().await.unwrap().unwrap();
    assert!(controller.authorize_code(&job).await.unwrap());
    assert_eq!(job.request.project.as_ref(), Some(&project));
    controller
        .finish_code(
            job,
            Some(json!({"exit_code":0,"stdout":"clean","stderr":""})),
        )
        .await
        .unwrap();
    sqlx::query("UPDATE workspace_leases SET closed_at=clock_timestamp()-interval '6 minutes' WHERE seat_id=$1")
      .bind(seat).execute(&pool).await.unwrap();
    controller.next().await.unwrap();
    let stop = controller.next().await.unwrap().unwrap();
    assert_eq!(stop.action, VmAction::Stop);
    controller.finish(&stop, true).await.unwrap();
    let second = store.claim_live().await.unwrap().unwrap();
    let context = store.plan_live(&second).await.unwrap();
    let resumed = context.development.unwrap();
    assert_eq!(resumed.submitted, 1);
    assert_eq!(resumed.project.0, project);
    assert_eq!(context.workspace_proof[0].project_id, Some(project.id));
    store
        .submit_development(&second, project.id, "cargo test --offline")
        .await
        .unwrap();
    let boot = controller.next().await.unwrap().unwrap();
    assert_eq!(boot.action, VmAction::Start);
    controller.finish(&boot, true).await.unwrap();
    let next = controller.claim_code().await.unwrap().unwrap();
    assert_eq!(next.request.project.as_ref(), Some(&project));
    assert_eq!(store.project(&admin, task.id).await.unwrap().submitted, 2);
    assert!(
        store
            .revoke_project(&other, task.id, project.id)
            .await
            .is_err()
    );
    store
        .revoke_project(&admin, task.id, project.id)
        .await
        .unwrap();
    assert!(!controller.authorize_code(&next).await.unwrap());
    assert_eq!(
        store.workspace(&admin, seat).await.unwrap().active_leases,
        0
    );
    let detail = store.detail(&admin, task.id).await.unwrap();
    store
        .retry_held(&admin, task.id, detail.task.revision)
        .await
        .unwrap();
    let after = store.claim_live().await.unwrap().unwrap();
    let context = store.plan_live(&after).await.unwrap();
    assert!(context.development.is_none() && context.workspace_proof.is_empty());
    assert!(
        store
            .submit_development(&after, project.id, "git status")
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn excel_only_runs_pinned_comparisons_and_keeps_evidence_private(pool: PgPool) {
    use axum::{Json, Router, routing::post};
    use openemployee_store::{ExcelComparison, Step, WindowsBinding};
    use serde_json::{Value, json};
    use std::{
        io::Write,
        os::unix::fs::OpenOptionsExt,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };
    let checks = Arc::new(AtomicUsize::new(0));
    let calls = checks.clone();
    let router = Router::new()
        .route(
            "/model",
            post(|Json(body): Json<Value>| async move {
                let content = body["messages"][1]["content"].as_str().unwrap();
                assert!(
                    !content.contains("ledger-2026")
                        && !content.contains("BillingSheet")
                        && !content.contains("windows-fixture-token")
                );
                let plan: Value = serde_json::from_str(content).unwrap();
                assert_eq!(plan["workspace_proof"], json!([]));
                let action = json!({"kind":"excel_compare","comparison":plan["excel_comparison"]});
                Json(json!({"choices":[{"message":{"content":action.to_string()}}]}))
            }),
        )
        .route(
            "/bridge",
            post(move |Json(mut request): Json<Value>| {
                let calls = calls.clone();
                async move {
                    assert_eq!(request["operation"], "excel.compare");
                    assert_eq!(request["job"]["workbook"], "ledger-2026");
                    assert_eq!(request["job"]["left_cell"], "A42");
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    if n == 1 {
                        request["job"]["sha256"] = json!("b".repeat(64));
                    }
                    let mut result = json!({"request":request,"read_only":true,"matched":true});
                    if n == 2 {
                        result["cell_value"] = json!("must not be stored");
                    }
                    Json(result)
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let (store, admin, seat) = workspace_fixture(
        pool,
        &format!("{base}/model"),
        &["workspace.desktop", "workspace.excel.compare"],
    )
    .await;
    let host = "excel-fixture";
    let provider = WorkspaceProvider::WindowsAttached;
    store
        .configure_workspace_host(host, provider, 1, 300)
        .await
        .unwrap();
    let mut controller = store.workspace_controller(host, provider).await.unwrap();
    store
        .bind_windows(
            &admin,
            seat,
            WindowsBinding {
                host: host.into(),
                target: "desktop-01".into(),
                enabled: true,
            },
        )
        .await
        .unwrap();
    let path = std::env::temp_dir().join(format!("oe-excel-{}", Uuid::new_v4()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .mode(0o600)
        .create_new(true)
        .open(&path)
        .unwrap();
    write!(
        file,
        "{}",
        json!({"host":host,"token":"windows-fixture-token","endpoint":format!("{base}/bridge")})
    )
    .unwrap();
    let bridge = windows::Bridge::load(host, Backend::WindowsAttached, path.clone()).unwrap();
    std::fs::remove_file(path).unwrap();
    let spec = |right: &str| ExcelComparison {
        workbook: "ledger-2026".into(),
        sheet: "BillingSheet".into(),
        sha256: "a".repeat(64),
        left_cell: "A42".into(),
        right_cell: right.into(),
    };
    for invalid in ["A42", "A0", "B1:B2", "=NOW()", "XFE10", "B1048577"] {
        assert!(
            store
                .configure_excel(&admin, seat, Some(spec(invalid)))
                .await
                .is_err()
        );
    }
    store
        .configure_excel(&admin, seat, Some(spec("B42")))
        .await
        .unwrap();
    // This fixture checks the comparison and its proof. A two-second model
    // budget also cut off the database work at 11 seconds on busy storage.
    let runtime = crate::execute::Runtime::new(Duration::from_secs(10)).unwrap();
    for (n, expected) in [
        "matched",
        "unconfirmed",
        "unconfirmed",
        "unconfirmed",
        "fenced",
    ]
    .iter()
    .enumerate()
    {
        let task = store
            .submit(
                &admin,
                seat,
                "Check totals",
                json!({}),
                &format!("excel-{n}"),
            )
            .await
            .unwrap();
        assert_eq!(
            runtime.step(&store, None).await.unwrap(),
            Step::Held { task_id: task.id }
        );
        if n == 4 {
            store.configure_excel(&admin, seat, None).await.unwrap();
        }
        if let Some(transition) = controller.next().await.unwrap() {
            assert_eq!(transition.action, VmAction::Start);
            controller.finish(&transition, true).await.unwrap();
        }
        if n == 0 {
            // Shutdown during selection rolls back; after commit a known
            // unsent comparison can be returned without calling the bridge.
            drop(controller.prepare_excel().await.unwrap());
            let unsent = controller.claim_excel().await.unwrap().unwrap();
            controller.defer_excel(unsent).await.unwrap();
            assert_eq!(checks.load(Ordering::SeqCst), 0);
        }
        if let Some(job) = controller.claim_excel().await.unwrap()
            && n != 3
        {
            let matched = bridge.compare(&job).await;
            controller.finish_excel(job, matched).await.unwrap();
        }
        assert!(controller.claim_excel().await.unwrap().is_none());
        let evidence = store.workspace_proof(&admin, task.id).await.unwrap();
        let detail = store.detail(&admin, task.id).await.unwrap();
        assert_eq!(evidence.len(), 1, "comparison {n}, wait: {:?}", detail.wait);
        assert_eq!(evidence[0].state, *expected);
        assert!(!json!(evidence).to_string().contains("must not be stored"));
        assert_eq!(
            store.workspace(&admin, seat).await.unwrap().active_leases,
            0
        );
        assert_eq!(detail.task.state, "waiting");
    }
    assert_eq!(checks.load(Ordering::SeqCst), 3);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn windows_session_bindings_retry_and_release_without_power_control(pool: PgPool) {
    use axum::{Json, Router, http::HeaderMap, routing::put};
    use openemployee_store::WindowsBinding;
    use serde_json::{Value, json};
    use std::{
        io::Write,
        os::unix::fs::OpenOptionsExt,
        sync::{Arc, Mutex},
    };
    let store = Store::from_pool(pool).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let worker = store.add_employee(&admin, "Worker").await.unwrap();
    let employee = store
        .authenticate(&store.employee_session(&admin, worker.id).await.unwrap())
        .await
        .unwrap();
    let received = Arc::new(Mutex::new(Vec::new()));
    let calls = received.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/session", listener.local_addr().unwrap());
    let router = Router::new().route(
        "/session",
        put(move |headers: HeaderMap, Json(mut body): Json<Value>| {
            let calls = calls.clone();
            async move {
                assert_eq!(headers["authorization"], "Bearer windows-fixture-token");
                let mut calls = calls.lock().unwrap();
                let key = headers["idempotency-key"].to_str().unwrap().to_owned();
                let first = !calls.iter().any(|(k, _)| *k == key);
                calls.push((key, body.clone()));
                let state = match body["operation"].as_str().unwrap() {
                    "attach" | "provision" => "ready",
                    "detach" | "release" => "released",
                    _ => panic!("unexpected lifecycle operation"),
                };
                if first && state == "ready" {
                    body["generation"] = json!(0);
                }
                Json(json!({"request":body,"state":state,"dedicated":true}))
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    for (index, backend, host, target) in [
        (0, Backend::WindowsAttached, "w1", "accounting-session"),
        (1, Backend::WindowsProvisioned, "w2", "office-pool"),
    ] {
        let seat = fixture.seats[index];
        let path = std::env::temp_dir().join(format!("oe-windows-{}", Uuid::new_v4()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        write!(file,"{}",json!({"host":host,"token":"windows-fixture-token","endpoint":endpoint,"allow_provisioning":index==1})).unwrap();
        let other = if index == 0 {
            Backend::WindowsProvisioned
        } else {
            Backend::WindowsAttached
        };
        assert!(Driver::new(host, other, None, None, Some(path.clone())).is_err());
        let driver = Driver::new(host, backend, None, None, Some(path.clone())).unwrap();
        std::fs::remove_file(path).unwrap();
        store
            .configure_workspace_host(host, backend.into(), 1, 300)
            .await
            .unwrap();
        let mut controller = store
            .workspace_controller(host, backend.into())
            .await
            .unwrap();
        let desktop = || WorkspaceRequest {
            host: host.into(),
            purpose: WorkspacePurpose::Desktop,
            seconds: 120,
        };
        let binding = |enabled| WindowsBinding {
            host: host.into(),
            target: target.into(),
            enabled,
        };
        assert!(
            store
                .request_workspace(&admin, seat, desktop())
                .await
                .is_err()
        );
        assert!(
            store
                .bind_windows(&employee, seat, binding(true))
                .await
                .is_err()
        );
        store
            .bind_windows(&admin, seat, binding(true))
            .await
            .unwrap();
        if index == 0 {
            assert!(
                store
                    .bind_windows(&admin, fixture.seats[2], binding(true))
                    .await
                    .is_err()
            );
        }
        assert!(
            store
                .request_workspace(
                    &admin,
                    seat,
                    WorkspaceRequest {
                        purpose: WorkspacePurpose::Code,
                        ..desktop()
                    }
                )
                .await
                .is_err()
        );
        assert!(controller.next().await.unwrap().is_none());
        store
            .request_workspace(&admin, seat, desktop())
            .await
            .unwrap();
        let start = controller.next().await.unwrap().unwrap();
        assert_eq!(start.windows_target.as_deref(), Some(target));
        assert!(!driver.apply(&start).await.unwrap(), "stale generation");
        let retry = controller.next().await.unwrap().unwrap();
        assert_eq!(retry.generation, start.generation);
        assert!(driver.apply(&retry).await.unwrap());
        controller.finish(&retry, true).await.unwrap();
        assert!(controller.next().await.unwrap().is_none());
        store
            .bind_windows(&admin, seat, binding(false))
            .await
            .unwrap();
        assert!(
            store
                .request_workspace(&admin, seat, desktop())
                .await
                .is_err()
        );
        let release = controller.next().await.unwrap().unwrap();
        assert_eq!(release.action, VmAction::Stop);
        assert!(driver.apply(&release).await.unwrap());
        controller.finish(&release, true).await.unwrap();
        let view = store.workspace(&admin, seat).await.unwrap();
        assert_eq!(view.state, "off");
        assert_eq!(view.active_leases, 0);
    }
    server.abort();
    let calls = received.lock().unwrap();
    assert_eq!(calls[0], calls[1]);
    assert_eq!(calls[3], calls[4]);
    assert_eq!(
        calls
            .iter()
            .map(|(_, body)| body["operation"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "attach",
            "attach",
            "detach",
            "provision",
            "provision",
            "release"
        ]
    );
}
fn request() -> WorkspaceRequest {
    WorkspaceRequest {
        host: HOST.into(),
        purpose: WorkspacePurpose::Code,
        seconds: 120,
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn on_demand_reclaim_restart_and_restore(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let [a, b, ..] = fixture.seats[..] else {
        panic!("missing two fixture seats")
    };
    store
        .configure_workspace_host(HOST, WorkspaceProvider::Simulated, 1, 300)
        .await
        .unwrap();
    let mut controller = store
        .workspace_controller(HOST, WorkspaceProvider::Simulated)
        .await
        .unwrap();
    assert!(controller.next().await.unwrap().is_none());
    assert!(
        store
            .workspace_controller(HOST, WorkspaceProvider::Simulated)
            .await
            .is_err()
    );

    let root = std::env::temp_dir().join(format!("openemployee-workspace-{}", Uuid::new_v4()));
    let driver = Driver::Simulated { root: root.clone() };
    let lease_a = store.request_workspace(&admin, a, request()).await.unwrap();
    let transition = controller.next().await.unwrap().unwrap();
    assert_eq!(
        (transition.seat_id, transition.action),
        (a, VmAction::Start)
    );
    assert!(driver.apply(&transition).await.unwrap());
    // Recover a boot that succeeded before the controller saved its receipt.
    drop(controller);
    let mut controller = loop {
        match store
            .workspace_controller(HOST, WorkspaceProvider::Simulated)
            .await
        {
            Ok(controller) => break controller,
            Err(openemployee_store::Error::Conflict(_)) => {
                tokio::time::sleep(Duration::from_millis(25)).await
            }
            Err(err) => panic!("{err}"),
        }
    };
    let resumed = controller.next().await.unwrap().unwrap();
    assert_eq!(resumed.generation, transition.generation);
    controller
        .finish(&resumed, driver.apply(&resumed).await.unwrap())
        .await
        .unwrap();
    let disk = root.join(a.simple().to_string());
    fs::write(disk.join("checkpoint"), b"persistent fixture state")
        .await
        .unwrap();

    let lease_b = store.request_workspace(&admin, b, request()).await.unwrap();
    assert!(
        controller.next().await.unwrap().is_none(),
        "cannot reclaim active work"
    );
    store
        .release_workspace(&admin, a, lease_a.id)
        .await
        .unwrap();
    let stop = controller.next().await.unwrap().unwrap();
    assert_eq!((stop.seat_id, stop.action), (a, VmAction::Stop));
    controller
        .finish(&stop, driver.apply(&stop).await.unwrap())
        .await
        .unwrap();
    let start = controller.next().await.unwrap().unwrap();
    assert_eq!((start.seat_id, start.action), (b, VmAction::Start));
    controller
        .finish(&start, driver.apply(&start).await.unwrap())
        .await
        .unwrap();

    store
        .release_workspace(&admin, b, lease_b.id)
        .await
        .unwrap();
    assert!(
        controller.next().await.unwrap().is_none(),
        "within warm window"
    );
    sqlx::query("UPDATE workspaces SET idle_since=clock_timestamp()-interval '301 seconds' WHERE seat_id=$1")
        .bind(b).execute(&pool).await.unwrap();
    let stop = controller.next().await.unwrap().unwrap();
    assert_eq!((stop.seat_id, stop.action), (b, VmAction::Stop));
    controller
        .finish(&stop, driver.apply(&stop).await.unwrap())
        .await
        .unwrap();

    store.request_workspace(&admin, a, request()).await.unwrap();
    let reboot = controller.next().await.unwrap().unwrap();
    controller
        .finish(&reboot, driver.apply(&reboot).await.unwrap())
        .await
        .unwrap();
    assert_eq!(
        fs::read(disk.join("checkpoint")).await.unwrap(),
        b"persistent fixture state"
    );
    store.retire_workspace(&admin, a, 30).await.unwrap();
    assert!(store.request_workspace(&admin, a, request()).await.is_err());
    assert!(matches!(
        store.restore_workspace(&admin, a).await,
        Err(openemployee_store::Error::Conflict(_))
    ));
    let archive = controller.next().await.unwrap().unwrap();
    assert_eq!(archive.action, VmAction::Stop);
    controller
        .finish(&archive, driver.apply(&archive).await.unwrap())
        .await
        .unwrap();
    store.restore_workspace(&admin, a).await.unwrap();
    assert!(
        store.request_workspace(&admin, a, request()).await.is_err(),
        "restore is paused"
    );
    assert_eq!(store.workspace(&admin, a).await.unwrap().active_leases, 0);
    fs::remove_dir_all(root).await.unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "benchmark: requires a disposable Postgres cluster"]
async fn fixture_wakes_at_one_thousand_seats(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let existing = fixture.seats[0];
    let ids:Vec<Uuid>=sqlx::query_scalar("WITH seed AS MATERIALIZED (
        SELECT gen_random_uuid() AS id, gen_random_uuid() AS principal FROM generate_series(1,997)
    ), people AS (
        INSERT INTO principals(id,name,kind) SELECT principal,'Benchmark worker','agent' FROM seed RETURNING id
    ) INSERT INTO seats(id,team_id,principal_id,name,role,role_digest,mode)
      SELECT seed.id,s.team_id,people.id,'Benchmark seat',s.role,s.role_digest,'replay'
      FROM seed JOIN people ON people.id=seed.principal CROSS JOIN seats s WHERE s.id=$1 RETURNING seats.id")
        .bind(existing).fetch_all(&pool).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM seats")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1000
    );
    store
        .configure_workspace_host(HOST, WorkspaceProvider::Simulated, 100, 300)
        .await
        .unwrap();
    let queued = Instant::now();
    let mut requests = tokio::task::JoinSet::new();
    for id in ids.into_iter().take(100) {
        let store = store.clone();
        let admin = admin.clone();
        requests.spawn(async move {
            let t = Instant::now();
            let lease = store
                .request_workspace(&admin, id, request())
                .await
                .unwrap();
            (lease, t.elapsed())
        });
    }
    let mut elapsed = Vec::new();
    while let Some(result) = requests.join_next().await {
        let (lease, t) = result.unwrap();
        assert_eq!(lease.state, "off");
        elapsed.push(t);
    }
    elapsed.sort();
    assert_eq!(elapsed.len(), 100);
    let wait = queued.elapsed();
    let boot = Instant::now();
    let root = std::env::temp_dir().join(format!("openemployee-benchmark-{}", Uuid::new_v4()));
    let driver = Driver::Simulated { root: root.clone() };
    let mut controller = store
        .workspace_controller(HOST, WorkspaceProvider::Simulated)
        .await
        .unwrap();
    for _ in 0..100 {
        let step = controller.next().await.unwrap().unwrap();
        assert_eq!(step.action, VmAction::Start);
        controller
            .finish(&step, driver.apply(&step).await.unwrap())
            .await
            .unwrap();
    }
    assert!(controller.next().await.unwrap().is_none());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM workspaces WHERE state='running'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        100
    );
    println!(
        "1000 seats, 100 concurrent fixture wakes: all queued {:.1?}, p95 {:.1?}, all simulated starts {:.1?}",
        wait,
        elapsed[94],
        boot.elapsed()
    );
    fs::remove_dir_all(root).await.unwrap();
}

async fn computation_fixture(pool: PgPool) -> (Store, openemployee_store::Human, Uuid) {
    workspace_fixture(pool, "http://127.0.0.1:1", &["workspace.code"]).await
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn an_expired_guest_result_cannot_resume_work_on_a_restarted_computer(pool: PgPool) {
    check_late_guest_result(pool, true).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_second_lease_on_the_same_computer_cannot_extend_a_guest_job(pool: PgPool) {
    check_late_guest_result(pool, false).await;
}

async fn check_late_guest_result(pool: PgPool, restart: bool) {
    let (store, admin, seat) = computation_fixture(pool.clone()).await;
    store
        .grant_workspace_code(
            &admin,
            seat,
            openemployee_store::WorkspaceCodeGrant {
                host: HOST.into(),
                enabled: true,
            },
        )
        .await
        .unwrap();
    let mut controller = store
        .workspace_controller(HOST, WorkspaceProvider::Libvirt)
        .await
        .unwrap();
    let task = store
        .submit(
            &admin,
            seat,
            "Prepare a sum",
            serde_json::json!({}),
            "late-result",
        )
        .await
        .unwrap();
    assert!(controller.next().await.unwrap().is_none());
    let lease = store.claim_live().await.unwrap().unwrap();
    store
        .submit_code_job(&lease, "print(40 + 2)")
        .await
        .unwrap();
    let start = controller.next().await.unwrap().unwrap();
    controller.finish(&start, true).await.unwrap();
    let job = controller.claim_code().await.unwrap().unwrap();
    assert!(controller.authorize_code(&job).await.unwrap());
    // Expire the original lease and let a different request wake the seat.
    // Do not claim any more code before delivering the old completion.
    sqlx::query("UPDATE workspace_leases SET expires_at=clock_timestamp() WHERE seat_id=$1")
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
    if restart {
        assert!(controller.next().await.unwrap().is_none());
        sqlx::query("UPDATE workspaces SET idle_since=clock_timestamp()-interval '301 seconds' WHERE seat_id=$1")
            .bind(seat).execute(&pool).await.unwrap();
        let stop = controller.next().await.unwrap().unwrap();
        assert_eq!(stop.action, VmAction::Stop);
        controller.finish(&stop, true).await.unwrap();
    }
    let fresh = store
        .request_workspace(&admin, seat, request())
        .await
        .unwrap();
    if restart {
        let current = controller.next().await.unwrap().unwrap();
        assert!(current.generation > start.generation);
        controller.finish(&current, true).await.unwrap();
    } else {
        assert_eq!(fresh.state, "running");
    }
    controller
        .finish_code(
            job,
            Some(serde_json::json!({"exit_code":0,"stdout":"late answer","stderr":""})),
        )
        .await
        .unwrap();
    let rows = store.workspace_proof(&admin, task.id).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, "uncertain");
    assert!(rows[0].result.is_none());
    assert!(store.claim_live().await.unwrap().is_none());
    assert!(controller.claim_code().await.unwrap().is_none());
    assert_eq!(
        store.workspace(&admin, seat).await.unwrap().active_leases,
        1
    );
    store
        .release_workspace(&admin, seat, fresh.id)
        .await
        .unwrap();
}

pub(crate) async fn workspace_fixture(
    pool: PgPool,
    endpoint: &str,
    capabilities: &[&str],
) -> (Store, openemployee_store::Human, Uuid) {
    use openemployee_domain::{
        Mode, RolePack,
        integrations::{DataRule, ModelProfile},
    };
    use openemployee_store::{Deploy, RegisterModel, SeatBudget};
    let store = Store::from_pool(pool).await.unwrap();
    let first = store
        .bootstrap("Code fixture", "Local operator")
        .await
        .unwrap();
    let admin = store.authenticate(&first).await.unwrap();
    let team = store.add_team(&admin, "Recording fixture").await.unwrap();
    let mut role: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/operations.json")).unwrap();
    role.capabilities = capabilities.iter().map(|c| (*c).to_owned()).collect();
    let digest = store.publish_role(&admin, role.clone()).await.unwrap();
    let model = store
        .register_model(
            &admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Unused model endpoint".into(),
                    endpoint: endpoint.into(),
                    model: "fixture".into(),
                    data: DataRule::AllAuthorized,
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: false,
                    max_call_micros: Some(0),
                    teams: Default::default(),
                    seats: Default::default(),
                },
                credential: None,
            },
            None,
        )
        .await
        .unwrap();
    let seat = store
        .deploy(
            &admin,
            Deploy {
                team_id: team.id,
                name: "Computation seat".into(),
                role: role.role,
                digest,
                mode: Mode::Supervised,
                primary: model.id,
                fallback: None,
                bindings: Default::default(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    store.company_budget(&admin, 0).await.unwrap();
    store
        .seat_budget(
            &admin,
            seat,
            SeatBudget {
                daily_ceiling: 0,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    store
        .configure_workspace_host(HOST, WorkspaceProvider::Libvirt, 1, 300)
        .await
        .unwrap();
    (store, admin, seat)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn approved_code_waits_for_workspace_and_releases_lease_with_evidence(pool: PgPool) {
    use openemployee_store::WorkspaceCodeGrant;
    let (store, admin, seat) = computation_fixture(pool).await;
    let mut controller = store
        .workspace_controller(HOST, WorkspaceProvider::Libvirt)
        .await
        .unwrap();
    assert!(controller.next().await.unwrap().is_none());
    let task = store
        .submit(
            &admin,
            seat,
            "Compute a synthetic sum",
            serde_json::json!({}),
            "work",
        )
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    assert!(
        store
            .submit_code_job(&lease, "print(40 + 2)")
            .await
            .is_err()
    );
    store
        .grant_workspace_code(
            &admin,
            seat,
            WorkspaceCodeGrant {
                host: HOST.into(),
                enabled: true,
            },
        )
        .await
        .unwrap();
    store
        .submit_code_job(&lease, "print(40 + 2)")
        .await
        .unwrap();
    assert!(store.claim_live().await.unwrap().is_none());
    assert!(controller.claim_code().await.unwrap().is_none());
    let boot = controller.next().await.unwrap().unwrap();
    assert_eq!(boot.action, VmAction::Start);
    // Simulate provider boot and a guest receipt; do not run any code on this host.
    controller.finish(&boot, true).await.unwrap();
    // A previous guest's readiness must not carry across a replacement.
    let stale = controller.code_candidate().await.unwrap().unwrap();
    sqlx::query("UPDATE workspaces SET generation=generation+1 WHERE seat_id=$1")
        .bind(seat)
        .execute(store.postgres())
        .await
        .unwrap();
    assert!(
        controller
            .prepare_code(stale)
            .await
            .unwrap()
            .commit()
            .await
            .unwrap()
            .is_none()
    );
    let candidate = controller.code_candidate().await.unwrap().unwrap();
    drop(controller.prepare_code(candidate).await.unwrap());
    let unsent = controller.claim_code().await.unwrap().unwrap();
    let original = unsent.request.job;
    controller.defer_code(unsent).await.unwrap();
    let job = controller.claim_code().await.unwrap().unwrap();
    assert_eq!(job.request.job, original);
    assert_eq!(job.request.task, task.id);
    assert!(controller.claim_code().await.unwrap().is_none());
    controller
        .finish_code(
            job,
            Some(serde_json::json!({"exit_code":0,"stdout":"42\n","stderr":""})),
        )
        .await
        .unwrap();
    assert_eq!(
        store.workspace(&admin, seat).await.unwrap().active_leases,
        0
    );
    let resume = store.claim_live().await.unwrap().unwrap();
    let context = store.plan_live(&resume).await.unwrap();
    assert_eq!(
        context.workspace_proof[0].result.as_ref().unwrap()["stdout"],
        "42\n"
    );
    store
        .propose_outcome(
            &resume,
            "Synthetic computation complete",
            &[context.workspace_proof[0].id],
        )
        .await
        .unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn packages_stay_pinned_across_wakes_and_revocation_fences_dispatch(pool: PgPool) {
    use openemployee_store::{PackageRequest, PackageSourceConfig, WorkspaceCodeGrant};
    let (store, admin, seat) = computation_fixture(pool).await;
    store
        .grant_workspace_code(
            &admin,
            seat,
            WorkspaceCodeGrant {
                host: HOST.into(),
                enabled: true,
            },
        )
        .await
        .unwrap();
    let mut controller = store
        .workspace_controller(HOST, WorkspaceProvider::Libvirt)
        .await
        .unwrap();
    let task = store
        .submit(
            &admin,
            seat,
            "Check totals",
            serde_json::json!({}),
            "calculate",
        )
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let source = store
        .add_package_source(
            &admin,
            seat,
            PackageSourceConfig {
                base_url: "https://example.invalid/registry".into(),
                reviewer_id: None,
            },
        )
        .await
        .unwrap();
    let module = "def total(values): return sum(values)";
    let mut input = PackageRequest {
        source_id: source.id,
        name: "ledger".into(),
        version: "1".into(),
        sha256: openemployee_domain::sha256(module.as_bytes()),
    };
    let package = store
        .stage_package(&admin, seat, &input, module.as_bytes())
        .await
        .unwrap();
    let script = "import ledger; print(ledger.total([1, 2]))";
    assert!(
        store
            .submit_code_with_packages(&lease, script, &[package.id])
            .await
            .is_err()
    );
    assert!(
        store
            .plan_live(&lease)
            .await
            .unwrap()
            .workspace_packages
            .is_empty()
    );
    store
        .review_package(&admin, seat, package.id, &package.sha256, true)
        .await
        .unwrap();
    assert_eq!(
        store.plan_live(&lease).await.unwrap().workspace_packages[0].id,
        package.id
    );
    store
        .submit_code_with_packages(&lease, script, &[package.id])
        .await
        .unwrap();
    let different = "def total(values): return 0";
    input.sha256 = openemployee_domain::sha256(different.as_bytes());
    let changed = store
        .stage_package(&admin, seat, &input, different.as_bytes())
        .await
        .unwrap();
    assert_ne!(changed.id, package.id);
    assert!(changed.approved_by.is_none());
    let boot = controller.next().await.unwrap().unwrap();
    controller.finish(&boot, true).await.unwrap();
    let job = controller.claim_code().await.unwrap().unwrap();
    assert_eq!(job.request.modules[0].content, module);
    assert_eq!(job.request.task, task.id);
    assert!(controller.authorize_code(&job).await.unwrap());
    controller.defer_code(job).await.unwrap();
    let candidate = controller.code_candidate().await.unwrap().unwrap();
    sqlx::query("UPDATE workspace_packages SET content='changed' WHERE id=$1")
        .bind(package.id)
        .execute(store.postgres())
        .await
        .unwrap();
    assert!(
        controller
            .prepare_code(candidate)
            .await
            .unwrap()
            .commit()
            .await
            .unwrap()
            .is_none(),
        "a package changed during guest readiness"
    );
    assert_eq!(
        store.workspace(&admin, seat).await.unwrap().active_leases,
        0
    );
    assert_eq!(
        store.workspace_proof(&admin, task.id).await.unwrap()[0].state,
        "fenced"
    );
    store
        .retry_held(&admin, task.id, task.revision)
        .await
        .unwrap();
    let next = store.claim_live().await.unwrap().unwrap();
    store
        .review_package(&admin, seat, changed.id, &changed.sha256, true)
        .await
        .unwrap();
    store
        .submit_code_with_packages(&next, script, &[changed.id])
        .await
        .unwrap();
    let starting = controller.claim_code().await.unwrap().unwrap();
    store
        .review_package(&admin, seat, changed.id, &changed.sha256, false)
        .await
        .unwrap();
    assert!(!controller.authorize_code(&starting).await.unwrap());
    assert!(controller.claim_code().await.unwrap().is_none());
    assert_eq!(
        store.workspace(&admin, seat).await.unwrap().active_leases,
        0
    );
    let proof = store.workspace_proof(&admin, task.id).await.unwrap();
    assert_eq!(proof[1].package_ids, [changed.id]);
    assert_eq!(proof[1].state, "fenced");
    store
        .retry_held(&admin, task.id, task.revision + 1)
        .await
        .unwrap();
    let next = store.claim_live().await.unwrap().unwrap();
    input.version = "2".into();
    let last = store
        .stage_package(&admin, seat, &input, different.as_bytes())
        .await
        .unwrap();
    store
        .review_package(&admin, seat, last.id, &last.sha256, true)
        .await
        .unwrap();
    store
        .submit_code_with_packages(&next, script, &[last.id])
        .await
        .unwrap();
    store
        .remove_package_source(&admin, seat, source.id)
        .await
        .unwrap();
    assert_eq!(
        store.workspace(&admin, seat).await.unwrap().active_leases,
        0
    );
    assert!(controller.claim_code().await.unwrap().is_none());
    assert_eq!(
        store.workspace_proof(&admin, task.id).await.unwrap()[2].state,
        "fenced"
    );
}
