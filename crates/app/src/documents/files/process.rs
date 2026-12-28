use super::*;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use tokio::sync::Semaphore;

const MAX_RESULT: usize = 4 * 1024 * 1024;
pub(crate) const PREFIX: &[u8; 4] = b"OEF1";
static ACTIVE: Semaphore = Semaphore::const_new(2);

pub(crate) fn read_frame(bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
    let frame = bytes.strip_prefix(PREFIX).context("unknown reader frame")?;
    let len = usize::from(*frame.first().context("missing format")?);
    ensure!((1..=16).contains(&len) && frame.len() > len + 1);
    let kind = std::str::from_utf8(&frame[1..=len])?;
    let input = &frame[1 + len..];
    let out = if let Some(format) = kind.strip_prefix("mm:") {
        serde_json::to_vec(&samples::project(format, input)?)?
    } else {
        serde_json::to_vec(&project(kind, input)?)?
    };
    ensure!(out.len() <= MAX_RESULT);
    Ok(out)
}

pub(crate) fn run_cli() -> anyhow::Result<()> {
    ensure!(
        fs::read_dir("/sys/class/net").is_err()
            || fs::read_dir("/sys/class/net")?.all(|e| e.is_ok_and(|v| v.file_name() == "lo"))
    );
    let status = fs::read_to_string("/proc/self/status")?;
    ensure!(
        status
            .lines()
            .any(|s| s.trim() == "CapEff:\t0000000000000000")
            && status.lines().any(|s| s.trim() == "NoNewPrivs:\t1")
    );
    let mut body = vec![];
    std::io::stdin()
        .take((MAX_BYTES + 22) as u64)
        .read_to_end(&mut body)?;
    std::io::stdout().write_all(&read_frame(&body)?)?;
    Ok(())
}

pub(crate) async fn extract(kind: String, bytes: Vec<u8>) -> anyhow::Result<Extraction> {
    ensure!(FORMATS.contains(&kind.as_str()) && (1..=MAX_BYTES).contains(&bytes.len()));
    let output = exchange(kind, bytes).await?;
    let extraction: Extraction = serde_json::from_slice(&output)?;
    extraction.validate()?;
    Ok(extraction)
}

pub(super) async fn exchange(kind: String, bytes: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    ensure!((1..=16).contains(&kind.len()) && (1..=MAX_BYTES).contains(&bytes.len()));
    let slot = ACTIVE.try_acquire().context("file readers busy")?;
    let result = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let mut frame = Vec::with_capacity(bytes.len() + 21);
        frame.extend_from_slice(PREFIX);
        frame.push(kind.len() as u8);
        frame.extend_from_slice(kind.as_bytes());
        frame.extend_from_slice(&bytes);
        let output = match std::env::var_os("OPENEMPLOYEE_PDF_WORKER") {
            Some(value) if value == "socket" => {
                crate::documents::pdf::exchange_frame(&frame, MAX_RESULT, Duration::from_secs(90))?
            }
            None => isolated(&frame)?,
            _ => anyhow::bail!("invalid reader mode"),
        };
        Ok::<_, anyhow::Error>(output)
    })
    .await??;
    Ok(result)
}

fn isolated(frame: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut cmd = Command::new("/usr/bin/prlimit");
    cmd.env_clear()
        .args([
            "--cpu=60",
            "--as=2147483648",
            "--fsize=0",
            "--core=0",
            "--",
            "/usr/bin/timeout",
            "-k",
            "1s",
            "80s",
            "/usr/bin/bwrap",
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
            "--cap-drop",
            "ALL",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            "--chdir",
            "/tmp",
            "--setenv",
            "TOKIO_WORKER_THREADS",
            "2",
            "--ro-bind",
        ])
        .arg(std::env::current_exe()?)
        .arg("/reader");
    for (variable, destination) in [
        ("OPENEMPLOYEE_READER_TOOLS", "/opt/reader"),
        ("OPENEMPLOYEE_WHISPER_MODEL", "/opt/whisper.bin"),
    ] {
        if let Some(value) = std::env::var_os(variable) {
            let path = Path::new(&value);
            ensure!(
                path.is_absolute()
                    && (if destination == "/opt/reader" {
                        path.is_dir()
                    } else {
                        path.is_file()
                    })
            );
            cmd.arg("--ro-bind").arg(path).arg(destination);
        }
    }
    if let Some(languages) = std::env::var_os("OPENEMPLOYEE_OCR_LANGUAGES") {
        cmd.args(["--setenv", "OPENEMPLOYEE_OCR_LANGUAGES"])
            .arg(languages);
    }
    cmd.args(["--remount-ro", "/", "--", "/reader", "source-reader"]);
    pipe(cmd, frame, MAX_RESULT)
}

pub(super) fn pipe(cmd: Command, bytes: &[u8], max: usize) -> anyhow::Result<Vec<u8>> {
    let (data, early) = pipe_prefix(cmd, bytes, max)?;
    ensure!(!early, "reader stopped before the end of its input");
    Ok(data)
}

// A time- or frame-bounded decoder may close stdin before the writer reaches
// the end. Only sample readers can accept this, and must flag truncation.
pub(super) fn pipe_prefix(
    mut cmd: Command,
    bytes: &[u8],
    max: usize,
) -> anyhow::Result<(Vec<u8>, bool)> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child.stdin.take().context("file input")?;
    let output = child.stdout.take().context("file output")?;
    let mut data = Vec::new();
    let (write, read) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || input.write_all(bytes));
        let read = output.take(max as u64 + 1).read_to_end(&mut data);
        (writer.join(), read)
    });
    let status = child.wait()?;
    ensure!(status.success() && read? <= max, "file extraction failed");
    let early = match write.map_err(|_| anyhow::anyhow!("file writer failed"))? {
        Ok(()) => false,
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => true,
        Err(error) => return Err(error.into()),
    };
    Ok((data, early))
}
