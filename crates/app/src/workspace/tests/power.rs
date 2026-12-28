use super::*;
use openemployee_store::Step;
use serde_json::json;
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

#[tokio::test]
async fn libvirt_start_waits_for_a_settled_running_domain() {
    let seat_id = uuid::Uuid::new_v4();
    let polls = Arc::new(Mutex::new(0_u8));
    let transition = WorkspaceTransition {
        seat_id,
        generation: 1,
        action: VmAction::Start,
        windows_target: None,
        simulation_disk: None,
    };
    let result = libvirt_transition(&transition, None, {
        let polls = Arc::clone(&polls);
        async move |args: &[&str]| match args[0] {
            "domstate" => {
                let mut polls = polls.lock().unwrap();
                *polls += 1;
                Ok(if *polls < 3 {
                    "shut off\n"
                } else {
                    "running\n"
                }
                .into())
            }
            "start" => Ok(String::new()),
            _ => panic!("unexpected libvirt operation"),
        }
    })
    .await
    .unwrap();
    assert!(result);
    assert_eq!(*polls.lock().unwrap(), 5);
}

// Stub only the command replies. The libvirt branch still decides whether
// to start, observe or shut down the requested domain.
#[derive(Default)]
struct Domains {
    running: Mutex<BTreeSet<String>>,
}

impl Domains {
    async fn apply(&self, step: &WorkspaceTransition) -> bool {
        libvirt_transition(step, None, async |args: &[&str]| {
            let [command, domain] = args else {
                panic!("unexpected libvirt operation")
            };
            assert_eq!(*domain, linux::domain_name(step.seat_id));
            let mut running = self.running.lock().unwrap();
            match *command {
                "domstate" if running.contains(*domain) => Ok("running\n".into()),
                "domstate" => Ok("shut off\n".into()),
                "start" => {
                    assert!(running.insert(domain.to_string()), "duplicate domain start");
                    Ok(String::new())
                }
                "shutdown" => {
                    assert!(running.remove(*domain), "duplicate shutdown");
                    Ok(String::new())
                }
                _ => panic!("unexpected libvirt operation"),
            }
        })
        .await
        .unwrap()
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_confirmed_cold_shutdown_fences_code_but_preserves_other_demand(pool: PgPool) {
    let (store, admin, seat) = computation_fixture(pool.clone()).await;
    let mut controller = store
        .workspace_controller(HOST, WorkspaceProvider::Libvirt)
        .await
        .unwrap();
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
    let task = store
        .submit(&admin, seat, "Save weekly total", json!({}), "save-total")
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    store.submit_code_job(&lease, "print(42)").await.unwrap();
    let boot = controller.next().await.unwrap().unwrap();
    controller.finish(&boot, true).await.unwrap();
    let job = controller.claim_code().await.unwrap().unwrap();
    assert!(controller.authorize_code(&job).await.unwrap());
    let other = store
        .request_workspace(&admin, seat, request())
        .await
        .unwrap();
    drop(controller);
    let mut replacement = reconnect(&store, HOST, WorkspaceProvider::Libvirt).await;
    let name = linux::domain_name(seat);
    for answer in [None, Some(""), Some("running"), Some("paused")] {
        reconcile_linux_power(&mut replacement, async |args: &[&str]| {
            if args[0] == "list" {
                return match answer {
                    None => anyhow::bail!("unreachable provider"),
                    Some("") => Ok("openemployee-unrelated\n".into()),
                    _ => Ok(format!("{name}\n")),
                };
            }
            assert_eq!(args, ["domstate", name.as_str()]);
            Ok(answer.unwrap().into())
        })
        .await
        .unwrap();
        assert!(replacement.next().await.unwrap().is_none());
        assert_eq!(
            store.workspace(&admin, seat).await.unwrap().active_leases,
            2
        );
        assert_eq!(
            store.workspace_proof(&admin, task.id).await.unwrap()[0].state,
            "running"
        );
    }
    reconcile_linux_power(&mut replacement, async |args: &[&str]| match args {
        [
            "list",
            "--inactive",
            "--state-shutoff",
            "--without-managed-save",
            "--name",
        ] => Ok(format!("{name}\n")),
        ["domstate", target] if *target == name => Ok("shut off\n".into()),
        _ => panic!("unexpected provider action"),
    })
    .await
    .unwrap();
    let stopped = store.workspace(&admin, seat).await.unwrap();
    assert_eq!(stopped.state, "off");
    assert_eq!(stopped.active_leases, 1);
    let restart = replacement.next().await.unwrap().unwrap();
    assert_eq!(restart.action, VmAction::Start);
    assert!(restart.generation > boot.generation);
    replacement.finish(&restart, true).await.unwrap();
    replacement
        .record_linux_shutdown(seat, boot.generation)
        .await
        .unwrap();
    replacement
        .finish_code(
            job,
            Some(json!({"exit_code":0,"stdout":"late success","stderr":""})),
        )
        .await
        .unwrap();
    assert_eq!(
        store.workspace(&admin, seat).await.unwrap().state,
        "running"
    );
    assert!(replacement.claim_code().await.unwrap().is_none());
    let proof = store.workspace_proof(&admin, task.id).await.unwrap();
    assert_eq!(proof[0].state, "uncertain");
    assert!(proof[0].result.is_none());
    store
        .release_workspace(&admin, seat, other.id)
        .await
        .unwrap();
    let events: i64 =
        sqlx::query_scalar("SELECT count(*) FROM history WHERE event='workspace.power_lost'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(events, 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn idle_deadline_survives_a_late_release_and_a_controller_restart(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    for (provider, host, seat, warm) in [
        (WorkspaceProvider::Simulated, "instant", fixture.seats[0], 0),
        (WorkspaceProvider::Libvirt, "late", fixture.seats[1], 300),
    ] {
        let mut controller = store
            .start_workspace_controller(host, provider, 1, warm)
            .await
            .unwrap();
        let lease = store
            .request_workspace(
                &admin,
                seat,
                WorkspaceRequest {
                    host: host.into(),
                    ..request()
                },
            )
            .await
            .unwrap();
        let start = controller.next().await.unwrap().unwrap();
        controller.finish(&start, true).await.unwrap();
        drop(controller);
        // Move the reservation into the past, not the workspace idle marker.
        // No controller was around to start the idle clock.
        if warm > 0 {
            sqlx::query(
                "UPDATE workspace_leases SET requested_at=clock_timestamp()-interval '421 seconds',
                expires_at=clock_timestamp()-interval '301 seconds' WHERE id=$1",
            )
            .bind(lease.id)
            .execute(&pool)
            .await
            .unwrap();
        }
        store
            .release_workspace(&admin, seat, lease.id)
            .await
            .unwrap();
        let mut replacement = reconnect(&store, host, provider).await;
        let stop = replacement
            .next()
            .await
            .unwrap()
            .expect("shutdown due on first poll");
        assert_eq!((stop.seat_id, stop.action), (seat, VmAction::Stop));
        replacement.finish(&stop, true).await.unwrap();
        assert!(replacement.next().await.unwrap().is_none());
    }
}

pub(super) async fn reconnect(
    store: &Store,
    host: &str,
    provider: WorkspaceProvider,
) -> openemployee_store::WorkspaceController {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match store.workspace_controller(host, provider).await {
                Ok(controller) => break controller,
                Err(openemployee_store::Error::Conflict(_)) => {
                    tokio::time::sleep(Duration::from_millis(25)).await
                }
                Err(err) => panic!("{err}"),
            }
        }
    })
    .await
    .unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn simulator_preserves_capacity_during_interrupted_wakes(pool: PgPool) {
    interrupted(pool, WorkspaceProvider::Simulated).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn libvirt_interface_preserves_capacity_during_interrupted_wakes(pool: PgPool) {
    interrupted(pool, WorkspaceProvider::Libvirt).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn missing_host_evidence_fences_a_late_wake_but_allows_shutdown(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let mut controller = store
        .start_workspace_controller(HOST, WorkspaceProvider::Simulated, 1, 300)
        .await
        .unwrap();
    store
        .request_workspace(&admin, seat, request())
        .await
        .unwrap();
    let start = controller.next().await.unwrap().unwrap();
    assert_eq!(start.action, VmAction::Start);
    let rules = json!({"workspace_proof":{
        "provider":"ops", "tenant":"north", "public_key":"A".repeat(43),
        "hosts":{(HOST):{"machine_id":Uuid::new_v4(),"backend":"simulated","image_sha256":"a".repeat(64)}}
    }});
    let mut parsed: openemployee_domain::controls::CompanyControls =
        serde_json::from_value(rules.clone()).unwrap();
    parsed.validate().unwrap();
    let required = parsed.workspace_proof.as_mut().unwrap();
    let duplicate = required.hosts[HOST].clone();
    required.hosts.insert("second-host".into(), duplicate);
    assert!(parsed.validate().is_err());
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(rules)
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        store.request_workspace(&admin, seat, request()).await,
        Err(openemployee_store::Error::Denied)
    ));
    controller.finish(&start, true).await.unwrap();
    let stop = controller.next().await.unwrap().unwrap();
    assert_eq!(stop.action, VmAction::Stop);
    assert!(stop.generation > start.generation);
    controller.finish(&stop, true).await.unwrap();
    assert!(controller.next().await.unwrap().is_none());
    let state = store.workspace(&admin, seat).await.unwrap();
    assert_eq!(state.state, "off");
    assert_eq!(state.active_leases, 0);
}

async fn interrupted(pool: PgPool, provider: WorkspaceProvider) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let [a, b, c] = fixture.seats[..] else {
        panic!("three fixture seats")
    };
    let root = std::env::temp_dir().join(format!("oe-power-{}", Uuid::new_v4()));
    let simulator = Driver::Simulated { root: root.clone() };
    let domains = Domains::default();
    let apply = async |step: &WorkspaceTransition| {
        if provider == WorkspaceProvider::Libvirt {
            domains.apply(step).await
        } else {
            simulator.apply(step).await.unwrap()
        }
    };
    let mut controller = store
        .start_workspace_controller(HOST, provider, 1, 300)
        .await
        .unwrap();
    store
        .configure_workspace_host("other", provider, 2, 300)
        .await
        .unwrap();
    let mut other = store.workspace_controller("other", provider).await.unwrap();
    let job = store.submit(&admin, a, "Match invoice", json!({
        "resource":"demo/billing/no-boot","field":"status","value":"matched","expected_revision":0
    }), "no-boot").await.unwrap();
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: job.id }
    );
    let review = store.detail(&admin, job.id).await.unwrap().review.unwrap();
    store
        .approve(&admin, review.id, &review.digest)
        .await
        .unwrap();
    assert!(
        matches!(store.fixture_step().await.unwrap(), Step::Verified { task_id, .. } if task_id == job.id)
    );
    assert!(controller.next().await.unwrap().is_none());
    let (first, second) = tokio::join!(
        store.request_workspace(&admin, a, request()),
        store.request_workspace(&admin, a, request()),
    );
    let (first, second) = (first.unwrap(), second.unwrap());
    let start = controller.next().await.unwrap().unwrap();
    assert_eq!((start.seat_id, start.action), (a, VmAction::Start));
    assert!(apply(&start).await);
    drop(controller);
    let mut controller = reconnect(&store, HOST, provider).await;
    let recovered = controller.next().await.unwrap().unwrap();
    assert_eq!(
        (recovered.generation, recovered.action),
        (start.generation, VmAction::Start)
    );
    let ready = apply(&recovered).await;
    store.release_workspace(&admin, a, first.id).await.unwrap();
    controller.finish(&recovered, ready).await.unwrap();
    assert_eq!(store.workspace(&admin, a).await.unwrap().state, "running");

    let queued = store.request_workspace(&admin, b, request()).await.unwrap();
    // A rejected replacement used to resize the live host before taking
    // its controller lock, admitting the queued computer without a slot.
    let (replacement, setup) = tokio::join!(
        store.start_workspace_controller(HOST, provider, 2, 0),
        store.configure_workspace_host(HOST, provider, 2, 0),
    );
    assert!(matches!(
        replacement,
        Err(openemployee_store::Error::Conflict(_))
    ));
    assert!(matches!(setup, Err(openemployee_store::Error::Conflict(_))));
    let duplicate = store.request_workspace(&admin, b, request()).await.unwrap();
    for _ in 0..2 {
        store
            .release_workspace(&admin, b, duplicate.id)
            .await
            .unwrap();
    }
    assert_eq!(store.workspace(&admin, b).await.unwrap().active_leases, 1);
    assert!(
        controller.next().await.unwrap().is_none(),
        "second lease still active"
    );
    let waiting = store.workspace_status(&admin, b).await.unwrap();
    assert!(waiting.waiting_for_capacity);
    assert_eq!(waiting.warm_seconds, Some(300));
    store
        .request_workspace(
            &admin,
            c,
            WorkspaceRequest {
                host: "other".into(),
                ..request()
            },
        )
        .await
        .unwrap();
    let independent = other.next().await.unwrap().unwrap();
    assert_eq!(independent.seat_id, c);
    other
        .finish(&independent, apply(&independent).await)
        .await
        .unwrap();
    store.release_workspace(&admin, a, second.id).await.unwrap();
    let off = controller.next().await.unwrap().unwrap();
    assert_eq!((off.seat_id, off.action), (a, VmAction::Stop));
    controller.finish(&off, apply(&off).await).await.unwrap();

    let boot = controller.next().await.unwrap().unwrap();
    assert_eq!((boot.seat_id, boot.action), (b, VmAction::Start));
    let accepted = apply(&boot).await;
    store.release_workspace(&admin, b, queued.id).await.unwrap();
    controller.finish(&boot, accepted).await.unwrap();
    assert_eq!(store.workspace(&admin, b).await.unwrap().state, "stopping");
    let returning = store.request_workspace(&admin, a, request()).await.unwrap();
    assert!(
        store
            .workspace_status(&admin, a)
            .await
            .unwrap()
            .waiting_for_capacity
    );
    let cleanup = controller.next().await.unwrap().unwrap();
    assert_eq!((cleanup.seat_id, cleanup.action), (b, VmAction::Stop));
    assert!(cleanup.generation > boot.generation);
    assert!(controller.finish(&boot, true).await.is_err());
    assert!(apply(&cleanup).await);
    controller.finish(&cleanup, false).await.unwrap();
    assert!(
        controller.next().await.unwrap().is_none(),
        "shutdown not yet confirmed"
    );
    sqlx::query("UPDATE workspaces SET retry_after=NULL WHERE seat_id=$1")
        .bind(b)
        .execute(&pool)
        .await
        .unwrap();
    let confirm = controller.next().await.unwrap().unwrap();
    assert_eq!(confirm.generation, cleanup.generation);
    controller
        .finish(&confirm, apply(&confirm).await)
        .await
        .unwrap();
    let next = controller.next().await.unwrap().unwrap();
    assert_eq!((next.seat_id, next.action), (a, VmAction::Start));
    assert!(next.generation > start.generation);
    assert!(controller.finish(&start, true).await.is_err());
    assert_eq!(store.workspace(&admin, c).await.unwrap().state, "running");

    // The provider already booted. The last request ends and another arrives
    // before either a controller poll or the original reply can record the gap.
    let result = apply(&next).await;
    store
        .release_workspace(&admin, a, returning.id)
        .await
        .unwrap();
    let fresh = store.request_workspace(&admin, a, request()).await.unwrap();
    assert_eq!(fresh.state, "stopping");
    controller.finish(&next, result).await.unwrap();
    let waiting = store.workspace(&admin, a).await.unwrap();
    assert_eq!(
        waiting.state, "stopping",
        "a replacement inherited an abandoned boot"
    );
    assert_eq!(waiting.active_leases, 1);
    let logged: serde_json::Value = sqlx::query_scalar(
        "SELECT detail FROM history WHERE event='workspace.start_withdrawn'
         AND detail->>'seat_id'=$1 AND detail->>'reason'='wake_replaced'",
    )
    .bind(a.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        logged,
        json!({"seat_id":a,"generation":next.generation,"reason":"wake_replaced"})
    );
    let stop = controller.next().await.unwrap().unwrap();
    assert_eq!((stop.seat_id, stop.action), (a, VmAction::Stop));
    assert!(apply(&stop).await);
    drop(controller);
    let mut controller = reconnect(&store, HOST, provider).await;
    let observed = controller.next().await.unwrap().unwrap();
    assert_eq!(
        (observed.generation, observed.action),
        (stop.generation, VmAction::Stop)
    );
    controller
        .finish(&observed, apply(&observed).await)
        .await
        .unwrap();
    let reboot = controller.next().await.unwrap().unwrap();
    assert_eq!((reboot.seat_id, reboot.action), (a, VmAction::Start));
    assert!(reboot.generation > stop.generation);
    assert!(controller.finish(&next, true).await.is_err());
    assert!(controller.finish(&stop, true).await.is_err());
    controller
        .finish(&reboot, apply(&reboot).await)
        .await
        .unwrap();
    assert!(controller.next().await.unwrap().is_none());
    // Retirement ends an active reservation without a warm wait. Neither
    // the archived generation nor an old release can affect a restored seat.
    store.retire_workspace(&admin, a, 30).await.unwrap();
    let archived = controller.next().await.unwrap().unwrap();
    assert_eq!((archived.seat_id, archived.action), (a, VmAction::Stop));
    assert!(store.restore_workspace(&admin, a).await.is_err());
    controller
        .finish(&archived, apply(&archived).await)
        .await
        .unwrap();
    store.restore_workspace(&admin, a).await.unwrap();
    let restored = store.workspace_status(&admin, a).await.unwrap();
    assert!(restored.paused && restored.purposes.is_empty());
    assert!(store.request_workspace(&admin, a, request()).await.is_err());
    store.pause_seat(&admin, a, false).await.unwrap();
    let resumed = store.request_workspace(&admin, a, request()).await.unwrap();
    store.release_workspace(&admin, a, fresh.id).await.unwrap();
    let after = controller.next().await.unwrap().unwrap();
    assert!(after.generation > archived.generation);
    assert!(controller.finish(&reboot, true).await.is_err());
    assert!(controller.finish(&archived, true).await.is_err());
    controller
        .finish(&after, apply(&after).await)
        .await
        .unwrap();
    let live = store.workspace(&admin, a).await.unwrap();
    assert_eq!((live.state.as_str(), live.active_leases), ("running", 1));
    store
        .release_workspace(&admin, a, resumed.id)
        .await
        .unwrap();
    if provider == WorkspaceProvider::Simulated {
        fs::remove_dir_all(root).await.unwrap();
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn retirement_during_boot_does_not_publish_a_running_workspace(pool: PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let provider = WorkspaceProvider::Simulated;
    store
        .configure_workspace_host(HOST, provider, 1, 300)
        .await
        .unwrap();
    let mut controller = store.workspace_controller(HOST, provider).await.unwrap();
    store
        .request_workspace(&admin, seat, request())
        .await
        .unwrap();
    let boot = controller.next().await.unwrap().unwrap();
    store.retire_workspace(&admin, seat, 30).await.unwrap();
    controller.finish(&boot, true).await.unwrap();
    let withdrawn = store.workspace(&admin, seat).await.unwrap();
    assert_eq!(withdrawn.state, "stopping");
    assert_eq!(withdrawn.last_error.as_deref(), Some("seat_retired"));
    let stop = controller.next().await.unwrap().unwrap();
    assert_eq!(stop.action, VmAction::Stop);
    assert!(stop.generation > boot.generation);
    assert!(controller.finish(&boot, true).await.is_err());
    assert!(store.restore_workspace(&admin, seat).await.is_err());
    controller.finish(&stop, true).await.unwrap();
    store.restore_workspace(&admin, seat).await.unwrap();
    let reasons: Vec<serde_json::Value> =
        sqlx::query_scalar("SELECT detail FROM history WHERE event='workspace.start_withdrawn'")
            .fetch_all(store.postgres())
            .await
            .unwrap();
    assert_eq!(
        reasons,
        vec![json!({"seat_id":seat,"generation":boot.generation,"reason":"seat_retired"})]
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn an_abandoned_boot_does_not_wait_for_a_start_retry(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let provider = WorkspaceProvider::Libvirt;
    store
        .configure_workspace_host(HOST, provider, 1, 300)
        .await
        .unwrap();
    let mut controller = store.workspace_controller(HOST, provider).await.unwrap();
    let lease = store
        .request_workspace(&admin, seat, request())
        .await
        .unwrap();
    let boot = controller.next().await.unwrap().unwrap();
    controller.finish(&boot, false).await.unwrap();
    sqlx::query(
        "UPDATE workspaces SET retry_after=clock_timestamp()+interval '1 hour' WHERE seat_id=$1",
    )
    .bind(seat)
    .execute(&pool)
    .await
    .unwrap();
    assert!(controller.next().await.unwrap().is_none());
    store
        .release_workspace(&admin, seat, lease.id)
        .await
        .unwrap();
    let stop = controller.next().await.unwrap().unwrap();
    assert_eq!(stop.action, VmAction::Stop);
    assert!(stop.generation > boot.generation);
    assert_eq!(
        store
            .workspace(&admin, seat)
            .await
            .unwrap()
            .last_error
            .as_deref(),
        Some("wake_withdrawn")
    );
}
