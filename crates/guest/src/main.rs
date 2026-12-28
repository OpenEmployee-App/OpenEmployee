//! Installed inside an approved Linux guest, where it receives jobs from QEMU
//! Guest Agent. The control service does not run this executable on the host.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, chown},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, ensure};
use openemployee_domain::guest::{GUEST_INPUT_BYTES, GuestRequest};
use serde::Serialize;
use uuid::Uuid;

mod browser;

const ROOT: &str = "/var/lib/openemployee-guest";
const COMPUTE_UID: u32 = 10_001;

#[derive(Serialize)]
struct Output {
    exit_code: i32,
    stdout: String,
    stderr: String,
}

fn read_output(path: PathBuf) -> anyhow::Result<String> {
    let mut bytes = Vec::new();
    File::open(path)?.take(4_096).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn task_directory(root: &Path, task: Uuid) -> PathBuf {
    root.join(format!("task-{}", task.simple()))
}

fn readonly(path: &Path, content: &str) -> anyhow::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o444)
        .open(path)?;
    file.write_all(content.as_bytes())?;
    file.set_permissions(fs::Permissions::from_mode(0o444))?;
    Ok(())
}

fn run(request: GuestRequest) -> anyhow::Result<Output> {
    ensure!(request.valid(), "invalid guest request");
    let root = Path::new(ROOT);
    let metadata = root.symlink_metadata()?;
    ensure!(metadata.is_dir() && metadata.uid() == 0 && metadata.mode() & 0o022 == 0);
    let data = match &request.project {
        Some(project) => root.join(format!("project-{}", project.id.simple())),
        None => task_directory(root, request.task),
    };
    match fs::DirBuilder::new().mode(0o700).create(&data) {
        Ok(()) => chown(&data, Some(COMPUTE_UID), Some(COMPUTE_UID))?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error.into()),
    }
    let metadata = data.symlink_metadata()?;
    ensure!(metadata.is_dir() && metadata.uid() == COMPUTE_UID);
    let scratch = root.join(format!("job-{}", request.job.simple()));
    fs::DirBuilder::new()
        .mode(0o711)
        .create(&scratch)
        .context("new guest job directory")?;
    let result = (|| -> anyhow::Result<Output> {
        let script = scratch.join("program.py");
        readonly(&script, &request.script)?;
        let modules = scratch.join("packages");
        fs::DirBuilder::new().mode(0o755).create(&modules)?;
        fs::set_permissions(&modules, fs::Permissions::from_mode(0o755))?;
        for file in &request.modules {
            readonly(&modules.join(format!("{}.py", file.name)), &file.content)?;
        }
        let stdout = scratch.join("stdout");
        let stderr = scratch.join("stderr");
        let create = |path: &Path| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
        };
        let mut command = Command::new("/usr/bin/prlimit");
        let engineering = request.project.is_some();
        command.args(if engineering {
            [
                "--cpu=75",
                "--as=4294967296",
                "--fsize=268435456",
                "--nproc=128",
            ]
        } else {
            ["--cpu=10", "--as=536870912", "--fsize=262144", "--nproc=32"]
        });
        command.args([
            "--",
            "/usr/bin/timeout",
            "-k",
            "1s",
            if engineering { "90s" } else { "12s" },
            "/usr/bin/bwrap",
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/bin",
            "/bin",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
            "--bind",
            data.to_str().context("persistent guest path")?,
            "/work",
            "--ro-bind",
            script.to_str().context("guest script path")?,
            "/program",
            "--ro-bind",
            modules.to_str().context("guest package path")?,
            "/packages",
            "--chdir",
            "/work",
            "--setenv",
            "HOME",
            "/work",
            "--setenv",
            "PATH",
            "/usr/bin",
        ]);
        if let Some(project) = request.project {
            let bundle = root.join(format!("{}.bundle", project.bundle_sha256));
            let info = bundle.symlink_metadata()?;
            ensure!(
                info.is_file() && info.uid() == 0 && info.mode() & 0o022 == 0,
                "untrusted repository bundle"
            );
            command.arg("--ro-bind").arg(bundle).args([
                "/source.bundle",
                "/usr/bin/sh",
                "-c",
                include_str!("develop.sh"),
                "develop",
                &project.bundle_sha256,
                &project.base_commit,
                &project.branch,
                project.agent.adapter().unwrap_or("native"),
            ]);
        } else {
            command.args([
                "/usr/bin/python3",
                "-I",
                "-B",
                "-c",
                "import runpy, sys; sys.path.append('/packages'); runpy.run_path('/program',run_name='__main__')",
            ]);
        }
        let exit = command
            .env_clear()
            .uid(COMPUTE_UID)
            .gid(COMPUTE_UID)
            .stdin(Stdio::null())
            .stdout(create(&stdout)?)
            .stderr(create(&stderr)?)
            .status()
            .context("start the isolated guest computation")?;
        Ok(Output {
            exit_code: exit.code().unwrap_or(126),
            stdout: read_output(stdout)?,
            stderr: read_output(stderr)?,
        })
    })();
    fs::remove_dir_all(&scratch)?;
    result
}

fn main() -> anyhow::Result<()> {
    let mut input = Vec::new();
    io::stdin()
        .lock()
        .take(GUEST_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut input)?;
    ensure!(input.len() <= GUEST_INPUT_BYTES, "guest request too large");
    if std::env::args().nth(1).as_deref() == Some("inspect-form") {
        let output = browser::inspect(&input)?;
        serde_json::to_writer(io::stdout().lock(), &output)?;
        return Ok(());
    }
    let job = serde_json::from_slice(&input)?;
    let output = run(job)?;
    serde_json::to_writer(io::stdout().lock(), &output)?;
    Ok(())
}
