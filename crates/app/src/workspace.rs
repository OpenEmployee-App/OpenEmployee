use std::{path::PathBuf, process::Stdio, time::Duration};

use anyhow::{Context, ensure};
use clap::ValueEnum;
use openemployee_store::{Store, VmAction, WorkspaceProvider, WorkspaceTransition};
#[cfg(any(test, not(target_os = "linux")))]
use tokio::fs;
use tokio::{
    process::Command,
    signal::unix::{Signal, SignalKind, signal},
};

mod guest;
mod linux;
pub(crate) mod packages;
pub(crate) mod projects;
#[cfg(target_os = "linux")]
mod simulation;
mod windows;

#[derive(Clone, Copy, ValueEnum)]
pub enum Backend {
    Simulated,
    Libvirt,
    WindowsAttached,
    WindowsProvisioned,
}

impl From<Backend> for WorkspaceProvider {
    fn from(backend: Backend) -> Self {
        match backend {
            Backend::Simulated => WorkspaceProvider::Simulated,
            Backend::Libvirt => WorkspaceProvider::Libvirt,
            Backend::WindowsAttached => WorkspaceProvider::WindowsAttached,
            Backend::WindowsProvisioned => WorkspaceProvider::WindowsProvisioned,
        }
    }
}

pub enum Driver {
    Simulated { root: PathBuf },
    Libvirt { image: Option<linux::Image> },
    Windows(windows::Bridge),
}

impl Driver {
    pub fn new(
        host: &str,
        backend: Backend,
        simulation_root: Option<PathBuf>,
        linux_image: Option<PathBuf>,
        windows_config: Option<PathBuf>,
    ) -> anyhow::Result<Self> {
        if matches!(
            backend,
            Backend::WindowsAttached | Backend::WindowsProvisioned
        ) {
            ensure!(
                simulation_root.is_none() && linux_image.is_none(),
                "Windows uses only --windows-config"
            );
            return Ok(Self::Windows(windows::Bridge::load(
                host,
                backend,
                windows_config.context("provide --windows-config")?,
            )?));
        }
        ensure!(
            windows_config.is_none(),
            "--windows-config requires a Windows provider"
        );
        match backend {
            Backend::WindowsAttached | Backend::WindowsProvisioned => unreachable!(),
            Backend::Simulated => {
                ensure!(
                    linux_image.is_none(),
                    "Linux image provisioning is only for libvirt"
                );
                Ok(Self::Simulated {
                    root: simulation_root.context("provide a simulator state directory")?,
                })
            }
            Backend::Libvirt => {
                ensure!(
                    simulation_root.is_none(),
                    "simulation-root is only for the simulator"
                );
                Ok(Self::Libvirt {
                    image: linux_image.as_deref().map(linux::Image::load).transpose()?,
                })
            }
        }
    }

    pub async fn apply(&self, request: &WorkspaceTransition) -> anyhow::Result<bool> {
        match self {
            Self::Windows(bridge) => bridge.apply(request).await,
            #[cfg(target_os = "linux")]
            Self::Simulated { root } => simulation::transition(root, request),
            #[cfg(not(target_os = "linux"))]
            Self::Simulated { root } => {
                let disk = root.join(request.seat_id.simple().to_string());
                let power = disk.join("powered");
                match request.action {
                    VmAction::Start => {
                        fs::create_dir_all(&disk).await?;
                        fs::write(power, request.generation.to_string()).await?;
                    }
                    VmAction::Stop => {
                        if let Err(error) = fs::remove_file(power).await
                            && error.kind() != std::io::ErrorKind::NotFound
                        {
                            return Err(error.into());
                        }
                    }
                }
                Ok(true)
            }
            Self::Libvirt { image } => libvirt_transition(request, image.as_ref(), virsh).await,
        }
    }
}

async fn libvirt_transition(
    request: &WorkspaceTransition,
    image: Option<&linux::Image>,
    command: impl AsyncFn(&[&str]) -> anyhow::Result<String>,
) -> anyhow::Result<bool> {
    let name = linux::domain_name(request.seat_id);
    let state = match command(&["domstate", &name]).await {
        Ok(state) => state,
        Err(error) => {
            let all = command(&["list", "--all", "--name"]).await?;
            if all.lines().any(|line| line.trim() == name) {
                return Err(error);
            }
            if request.action == VmAction::Stop {
                return Ok(true);
            }
            image
                .context("no approved Linux image or provisioned domain")?
                .define(request.seat_id)
                .await?;
            command(&["domstate", &name]).await?
        }
    };
    match (request.action, state.trim()) {
        (VmAction::Start, "running") | (VmAction::Stop, "shut off") => Ok(true),
        (VmAction::Start, "shut off") => {
            command(&["start", &name]).await?;
            wait_for_libvirt_state(&name, "running", &command).await
        }
        (VmAction::Stop, "running" | "paused" | "blocked") => {
            command(&["shutdown", &name]).await?;
            wait_for_libvirt_state(&name, "shut off", &command).await
        }
        _ => Ok(false),
    }
}

async fn wait_for_libvirt_state(
    name: &str,
    expected: &str,
    command: &impl AsyncFn(&[&str]) -> anyhow::Result<String>,
) -> anyhow::Result<bool> {
    let mut settled = 0_u8;
    for attempt in 0..40 {
        if command(&["domstate", name])
            .await
            .is_ok_and(|state| state.trim() == expected)
        {
            settled += 1;
            if settled >= 3 {
                return Ok(true);
            }
        } else {
            settled = 0;
        }
        if attempt < 39 {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    Ok(false)
}

async fn virsh(args: &[&str]) -> anyhow::Result<String> {
    let process = Command::new("virsh")
        .env("LC_ALL", "C")
        .args(["--connect", "qemu:///system"])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(10), process).await??;
    ensure!(
        out.status.success(),
        "libvirt did not complete the requested transition"
    );
    Ok(String::from_utf8(out.stdout)?)
}

async fn reconcile_linux_power(
    controller: &mut openemployee_store::WorkspaceController,
    command: impl AsyncFn(&[&str]) -> anyhow::Result<String>,
) -> anyhow::Result<()> {
    let running = controller.running_linux_guests().await?;
    if running.is_empty() {
        return Ok(());
    }
    // Only positive, cold shutoffs are authoritative. A failed query or a
    // missing, paused or saved domain does not free a slot or permit a boot.
    let Ok(names) = command(&[
        "list",
        "--inactive",
        "--state-shutoff",
        "--without-managed-save",
        "--name",
    ])
    .await
    else {
        return Ok(());
    };
    let stopped: std::collections::HashSet<_> = names.lines().collect();
    for (seat, generation) in running {
        let name = linux::domain_name(seat);
        if stopped.contains(name.as_str())
            && command(&["domstate", &name])
                .await
                .is_ok_and(|state| state.trim() == "shut off")
        {
            controller.record_linux_shutdown(seat, generation).await?;
        }
    }
    Ok(())
}

// Keep a receiver alive while the controller is busy: a fresh ctrl_c()
// between polls would miss a signal delivered during a transition.
struct Shutdown {
    interrupt: Signal,
    terminate: Signal,
}

impl Shutdown {
    fn listen() -> std::io::Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    async fn wait(&mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => (),
            _ = self.terminate.recv() => (),
        }
    }

    async fn requested(&mut self) -> bool {
        tokio::select! {
            biased;
            () = self.wait() => true,
            () = std::future::ready(()) => false,
        }
    }
}

pub async fn run(
    store: &Store,
    host: &str,
    backend: Backend,
    capacity: i32,
    warm_seconds: i32,
    driver: Driver,
    once: bool,
) -> anyhow::Result<()> {
    let mut shutdown = Shutdown::listen()?;
    if matches!(backend, Backend::Simulated) {
        store.require_fixture().await?;
    }
    let provider = backend.into();
    let mut controller = tokio::select! {
        biased;
        () = shutdown.wait() => return Ok(()),
        controller = store.start_workspace_controller(host, provider, capacity, warm_seconds) => controller?,
    };
    let mut power_check = tokio::time::Instant::now();
    loop {
        if matches!(&driver, Driver::Libvirt { .. }) && tokio::time::Instant::now() >= power_check {
            tokio::select! {
                biased;
                () = shutdown.wait() => return Ok(()),
                result = reconcile_linux_power(&mut controller, virsh) => result?,
            }
            power_check = tokio::time::Instant::now() + Duration::from_secs(10);
        }
        // No provider work has started while polling. A committed transition
        // remains journaled for the next lock owner. Once dispatched, keep
        // the host lock until the provider outcome is recorded.
        let step = tokio::select! {
            biased;
            () = shutdown.wait() => return Ok(()),
            step = controller.next() => step?,
        };
        if let Some(step) = step {
            let success = driver.apply(&step).await.unwrap_or(false);
            controller.finish(&step, success).await?;
            println!("{}", serde_json::to_string(&step)?);
        }
        #[cfg(target_os = "linux")]
        if let Driver::Simulated { root } = &driver {
            let claim = tokio::select! {
                biased;
                ()=shutdown.wait()=>return Ok(()),
                result=controller.prepare_archive()=>result?,
            };
            if let Some(claim) = claim {
                // Once started, finish the local unlink and its receipt
                // under the same host lock. Never dispatch this to a guest.
                let outcome = controller
                    .apply_archive(&claim, |seat, disk, archive| {
                        simulation::dispose(root, seat, disk, archive).is_ok()
                    })
                    .await;
                match outcome {
                    Ok(true) | Err(openemployee_store::Error::Conflict(_)) => {}
                    Ok(false) => {
                        eprintln!("Simulated archive needs manual review; check computer status.")
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        }
        if matches!(&driver, Driver::Libvirt { .. }) {
            // Keep readiness outside the transaction. Selection and final
            // checks can roll back; a commit in progress must be observed.
            let code = tokio::select! {
                biased;
                () = shutdown.wait() => return Ok(()),
                claim = async {
                    let Some(candidate) = controller.code_candidate().await? else { return Ok(None) };
                    if !guest::ready(candidate.seat_id).await { return Ok(None) }
                    controller.prepare_code(candidate).await.map(Some)
                } => match claim? {
                    Some(pending) => pending.commit().await?,
                    None => None,
                },
            };
            if let Some(job) = code {
                if shutdown.requested().await {
                    controller.defer_code(job).await?;
                    return Ok(());
                }
                match guest::run_code(&job).await {
                    guest::Completion::NotStarted => controller.defer_code(job).await?,
                    guest::Completion::Finished(result) => {
                        controller.finish_code(job, Some(result)).await?
                    }
                    guest::Completion::Uncertain => controller.finish_code(job, None).await?,
                }
            }
            // Browser inspection remains queued until its outcome is recorded.
            let browser = tokio::select! {
                biased;
                () = shutdown.wait() => return Ok(()),
                job = async {
                    let Some(job) = controller.browser_job().await? else { return Ok(None) };
                    if guest::ready(job.seat_id).await && controller.browser_current(&job).await? {
                        return Ok::<_, openemployee_store::Error>(Some(job));
                    }
                    Ok(None)
                } => job?,
            };
            if let Some(job) = browser {
                if shutdown.requested().await {
                    return Ok(());
                }
                let forms = guest::inspect(&job).await;
                controller.finish_browser(job, &forms).await?;
            }
        } else if let Driver::Windows(bridge) = &driver {
            let job = tokio::select! {
                biased;
                () = shutdown.wait() => return Ok(()),
                claim = controller.prepare_excel() => claim?.commit().await?,
            };
            if let Some(job) = job {
                if shutdown.requested().await {
                    controller.defer_excel(job).await?;
                    return Ok(());
                }
                let matched = bridge.compare(&job).await;
                controller.finish_excel(job, matched).await?;
            }
        }
        if once {
            return Ok(());
        }
        tokio::select! {
            biased;
            () = shutdown.wait() => return Ok(()),
            _ = tokio::time::sleep(Duration::from_millis(200)) => (),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
