#![cfg(target_os = "linux")]
//! Exercise the CLI process and its PostgreSQL host lock, never a real guest.
use openemployee_store::{Store, WorkspaceProvider, WorkspacePurpose, WorkspaceRequest};
use sqlx::{PgPool, Postgres, Transaction};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    process::{Child, Command},
    time::{sleep, timeout},
};
use uuid::Uuid;

const HOST: &str = "shutdown-test";

struct Simulator {
    root: PathBuf,
    url: url::Url,
}

impl Drop for Simulator {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Simulator {
    async fn new(pool: &PgPool) -> Self {
        let mut url = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
        let name: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(pool.connect_options().get_database(), Some(name.as_str()));
        url.set_path(&name);
        let root = std::env::temp_dir().join(format!("oe-drain-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        Self { root, url }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_openemployee"));
        command
            .env_clear()
            .env("DATABASE_URL", self.url.as_str())
            .env("TOKIO_WORKER_THREADS", "2")
            .stdout(Stdio::null())
            .kill_on_drop(true);
        command
    }

    fn start(&self) -> Child {
        self.command()
            .args([
                "workspace-controller",
                "--host",
                HOST,
                "--provider",
                "simulated",
                "--capacity",
                "2",
                "--warm-seconds",
                "0",
                "--simulation-root",
            ])
            .arg(&self.root)
            .spawn()
            .unwrap()
    }

    fn power(&self, seat: Uuid) -> PathBuf {
        self.root.join(seat.simple().to_string()).join("powered")
    }
}

fn request() -> WorkspaceRequest {
    WorkspaceRequest {
        host: HOST.into(),
        purpose: WorkspacePurpose::Code,
        seconds: 180,
    }
}

fn stop(child: &Child, signal: &str) {
    let status = std::process::Command::new("kill")
        .args(["-s", signal, &child.id().unwrap().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
}

async fn exited(child: &mut Child) {
    let status = timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("controller missed shutdown")
        .unwrap();
    assert!(
        status.success(),
        "controller did not exit cleanly: {status}"
    );
}

// Do not guess when the child is in the critical section from elapsed time.
async fn wait_for_blocked(lock: &mut Transaction<'_, Postgres>) {
    timeout(Duration::from_secs(20), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
             AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
        )
        .fetch_one(&mut **lock)
        .await
        .unwrap()
        {
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("controller did not reach the fixture lock");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn shutdown_interrupts_all_three_job_selection_waits(pool: PgPool) {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let sim = Simulator::new(&pool).await;
    Store::from_pool(pool.clone())
        .await
        .unwrap()
        .seed_fixture()
        .await
        .unwrap();
    // No workspace is provisioned. EXCLUSIVE permits reads during the power
    // poll, but blocks the job selector's housekeeping UPDATE.
    for (host, statement) in [
        ("code", "LOCK TABLE workspace_code_jobs IN EXCLUSIVE MODE"),
        (
            "browser",
            "LOCK TABLE workspace_browser_jobs IN EXCLUSIVE MODE",
        ),
        ("excel", "LOCK TABLE excel_jobs IN EXCLUSIVE MODE"),
    ] {
        let mut lock = pool.begin().await.unwrap();
        sqlx::query(statement).execute(&mut *lock).await.unwrap();
        let mut command = sim.command();
        command.args(["workspace-controller", "--host", host, "--provider"]);
        if host == "excel" {
            let path = sim.root.join("windows.json");
            let mut file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&path)
                .unwrap();
            let config = serde_json::json!({"host":host,"endpoint":"http://127.0.0.1:1/unused","token":"local-fixture-only"});
            write!(file, "{config}").unwrap();
            command
                .args(["windows-attached", "--windows-config"])
                .arg(path);
        } else {
            command.arg("libvirt");
        }
        let mut child = command.spawn().unwrap();
        wait_for_blocked(&mut lock).await;
        stop(&child, if host == "browser" { "INT" } else { "TERM" });
        let stopped = timeout(Duration::from_secs(3), child.wait()).await;
        lock.rollback().await.unwrap();
        exited(&mut child).await;
        assert!(stopped.is_ok(), "shutdown waited for {host} job selection");
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn interrupt_while_waiting_does_not_start_queued_work(pool: PgPool) {
    let sim = Simulator::new(&pool).await;
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let owner = store.authenticate(&fixture.admin_token).await.unwrap();
    let (first, next) = (fixture.seats[0], fixture.seats[1]);
    store
        .configure_workspace_host(HOST, WorkspaceProvider::Simulated, 2, 0)
        .await
        .unwrap();
    store
        .request_workspace(&owner, first, request())
        .await
        .unwrap();
    let mut child = sim.start();
    timeout(Duration::from_secs(20), async {
        while store.workspace(&owner, first).await.unwrap().state != "running" {
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let original = std::fs::read(sim.power(first)).unwrap();
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("SELECT name FROM workspace_hosts WHERE name=$1 FOR NO KEY UPDATE")
        .bind(HOST)
        .execute(&mut *lock)
        .await
        .unwrap();
    wait_for_blocked(&mut lock).await;
    store
        .request_workspace(&owner, next, request())
        .await
        .unwrap();
    stop(&child, "INT");
    let interrupted = timeout(Duration::from_secs(2), child.wait()).await;
    lock.rollback().await.unwrap();
    exited(&mut child).await;
    assert!(interrupted.is_ok(), "shutdown waited for unclaimed work");
    // The backend may still need to observe the closed connection after
    // its lock wait. Start a successor only once the host lock is free.
    timeout(Duration::from_secs(10), async {
        while store
            .workspace_status(&owner, first)
            .await
            .unwrap()
            .controller_connected
            == Some(true)
        {
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let queued = store.workspace(&owner, next).await.unwrap();
    assert_eq!(queued.state, "off");
    assert_eq!(queued.active_leases, 1);
    assert!(!sim.power(next).exists());
    assert_eq!(std::fs::read(sim.power(first)).unwrap(), original);

    // The successor uses the original reservations, not a second request.
    let mut replacement = sim.start();
    timeout(Duration::from_secs(20), async {
        while store.workspace(&owner, next).await.unwrap().state != "running" {
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(std::fs::read(sim.power(first)).unwrap(), original);
    assert!(sim.power(next).exists());
    stop(&replacement, "TERM");
    exited(&mut replacement).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn terminate_after_provider_start_drains_acknowledgement(pool: PgPool) {
    let sim = Simulator::new(&pool).await;
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let owner = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    store
        .configure_workspace_host(HOST, WorkspaceProvider::Simulated, 2, 0)
        .await
        .unwrap();
    store
        .request_workspace(&owner, seat, request())
        .await
        .unwrap();
    // Hold only the provider acknowledgement. Initial registration and claim
    // complete normally, and the simulator has already powered on.
    sqlx::raw_sql(
        "CREATE FUNCTION delay_boot_ack() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN PERFORM pg_advisory_xact_lock(193344); RETURN NEW; END $$;
        CREATE TRIGGER delay_boot BEFORE UPDATE ON workspaces
        FOR EACH ROW WHEN (OLD.state='starting' AND NEW.state='running')
        EXECUTE FUNCTION delay_boot_ack()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(193344)")
        .execute(&mut *lock)
        .await
        .unwrap();
    let mut child = sim.start();
    wait_for_blocked(&mut lock).await;
    assert!(sim.power(seat).exists());
    stop(&child, "TERM");
    assert!(
        timeout(Duration::from_millis(250), child.wait())
            .await
            .is_err()
    );
    lock.rollback().await.unwrap();
    exited(&mut child).await;
    let workspace = store.workspace(&owner, seat).await.unwrap();
    assert_eq!(workspace.state, "running");
    assert_eq!(workspace.active_leases, 1);
}
