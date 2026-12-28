use std::{
    fs,
    io::{Read, Write},
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use super::Text;
use anyhow::{Context, ensure};
use tokio::sync::Semaphore;

static READERS: Semaphore = Semaphore::const_new(2);
const OUTPUT_CAP: u64 = 1024 * 1024;
const INPUT_CAP: usize = 8 * 1024 * 1024;
const SOCKET: &str = "/run/openemployee-pdf/worker.sock";
const READY: &[u8; 4] = b"OEP1";

pub(crate) fn health() -> anyhow::Result<()> {
    let mut stream = UnixStream::connect(SOCKET)?;
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    stream.write_all(&0_u32.to_be_bytes())?;
    let mut response = [0; 4];
    stream.read_exact(&mut response)?;
    ensure!(&response == READY, "unexpected PDF reader response");
    Ok(())
}

fn exchange(bytes: &[u8]) -> anyhow::Result<String> {
    Ok(String::from_utf8(exchange_frame(
        bytes,
        OUTPUT_CAP as usize,
        Duration::from_secs(10),
    )?)?)
}

pub(super) fn exchange_frame(
    bytes: &[u8],
    cap: usize,
    deadline: Duration,
) -> anyhow::Result<Vec<u8>> {
    let mut stream = UnixStream::connect(SOCKET)?;
    stream.set_read_timeout(Some(deadline))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    stream.write_all(&(bytes.len() as u32).to_be_bytes())?;
    stream.write_all(bytes)?;
    let mut length = [0; 4];
    stream.read_exact(&mut length)?;
    let size = u32::from_be_bytes(length) as usize;
    ensure!((1..=cap).contains(&size));
    let mut reply = vec![0; size];
    stream.read_exact(&mut reply)?;
    Ok(reply)
}

fn handle(mut stream: UnixStream) -> anyhow::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut length = [0; 4];
    stream.read_exact(&mut length)?;
    let size = u32::from_be_bytes(length) as usize;
    // A zero-length frame is reserved for a readiness check.
    if size == 0 {
        stream.write_all(READY)?;
        return Ok(());
    }
    ensure!((5..=INPUT_CAP + 21).contains(&size));
    let mut bytes = vec![0; size];
    stream.read_exact(&mut bytes)?;
    if bytes.starts_with(b"OEF1") {
        let records = super::files::read_frame(&bytes)?;
        stream.write_all(&(records.len() as u32).to_be_bytes())?;
        stream.write_all(&records)?;
        return Ok(());
    }
    ensure!(bytes.starts_with(b"%PDF-") && size <= INPUT_CAP);
    let text = convert(&bytes, true)?;
    stream.write_all(&(text.len() as u32).to_be_bytes())?;
    stream.write_all(text.as_bytes())?;
    Ok(())
}

pub(crate) fn serve() -> anyhow::Result<()> {
    let status = fs::read_to_string("/proc/self/status")?;
    ensure!(
        status
            .lines()
            .any(|line| line.starts_with("Uid:")
                && line.split_whitespace().skip(1).all(|id| id != "0"))
            && status.lines().any(|line| line.trim() == "NoNewPrivs:\t1")
            && status
                .lines()
                .any(|line| line.trim() == "CapEff:\t0000000000000000"),
        "requires a restricted non-root container"
    );
    ensure!(
        fs::read_dir("/sys/class/net")?.all(|entry| entry.is_ok_and(|e| e.file_name() == "lo")),
        "the PDF worker requires a networkless container"
    );
    ensure!(
        fs::read_to_string("/proc/mounts")?.lines().any(|line| {
            let mut fields = line.split_ascii_whitespace();
            fields.nth(1) == Some("/")
                && fields
                    .nth(1)
                    .is_some_and(|s| s.split(',').any(|m| m == "ro"))
        }),
        "the PDF worker requires a read-only root"
    );
    let path = Path::new(SOCKET);
    let directory = path.parent().context("worker directory")?;
    ensure!(
        directory.symlink_metadata()?.is_dir()
            && directory.metadata()?.permissions().mode() & 0o077 == 0
    );
    let lock = fs::File::create(directory.join("reader.lock"))?;
    lock.try_lock().context("another PDF worker is active")?;
    if let Ok(entry) = path.symlink_metadata() {
        ensure!(entry.file_type().is_socket());
        fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    for stream in listener.incoming() {
        let stream = stream?;
        if let Ok(slot) = READERS.try_acquire() {
            std::thread::spawn(move || {
                let _permit = slot;
                let _ = handle(stream);
            });
        }
    }
    Ok(())
}

pub(super) fn extract(bytes: &[u8], out: &mut Text) -> anyhow::Result<()> {
    ensure!(
        bytes.starts_with(b"%PDF-") && bytes.len() <= INPUT_CAP,
        "invalid PDF or size"
    );
    let _slot = READERS.try_acquire().context("PDF readers busy")?;
    let text = match std::env::var_os("OPENEMPLOYEE_PDF_WORKER") {
        Some(value) if value == "socket" => exchange(bytes)?,
        None => convert(bytes, false)?,
        _ => anyhow::bail!("invalid PDF worker setting"),
    };
    ensure!(!text.trim().is_empty(), "no extractable PDF text");
    out.push("[PDF excerpt: up to 16 pages]\n");
    out.push(&text);
    Ok(())
}

fn convert(bytes: &[u8], isolated_worker: bool) -> anyhow::Result<String> {
    let mut command = Command::new("/usr/bin/prlimit");
    command.env_clear().args([
        "--cpu=4",
        "--as=402653184",
        "--fsize=0",
        "--core=0",
        "--",
        "/usr/bin/timeout",
        "-k",
        "1s",
        "6s",
    ]);
    if !isolated_worker {
        command.args([
            "/usr/bin/bwrap",
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            "--chdir",
            "/tmp",
        ]);
    }
    let mut child = command
        .args([
            "/usr/bin/pdftotext",
            "-q",
            "-enc",
            "UTF-8",
            "-f",
            "1",
            "-l",
            "16",
            "-",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child.stdin.take().context("PDF input")?;
    let output = child.stdout.take().context("PDF output")?;
    // Consume the two pipes concurrently. Never accumulate an unbounded response.
    let mut text = Vec::new();
    let (write, read) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || input.write_all(bytes));
        let read = output.take(OUTPUT_CAP + 1).read_to_end(&mut text);
        (writer.join(), read)
    });
    let status = child.wait()?;
    write.map_err(|_| anyhow::anyhow!("PDF input failed"))??;
    ensure!(
        status.success() && read? as u64 <= OUTPUT_CAP,
        "PDF extraction failed"
    );
    Ok(String::from_utf8(text)?)
}

#[cfg(all(test, feature = "pdf-acceptance"))]
mod tests {
    use super::*;
    use crate::documents::preview;
    use std::fmt::Write;

    fn invoice() -> Vec<u8> {
        let stream = "BT /F1 14 Tf 50 720 Td (Invoice 203: paid) Tj ET";
        let objects=[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            format!("<< /Length {} >>\nstream\n{stream}\nendstream",stream.len()),
        ];
        let mut bytes = String::from("%PDF-1.4\n");
        let mut table = String::from("xref\n0 6\n0000000000 65535 f \n");
        for (n, object) in objects.iter().enumerate() {
            writeln!(table, "{:010} 00000 n ", bytes.len()).unwrap();
            writeln!(bytes, "{} 0 obj\n{object}\nendobj", n + 1).unwrap();
        }
        let start = bytes.len();
        writeln!(
            bytes,
            "{table}trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF"
        )
        .unwrap();
        bytes.into_bytes()
    }

    #[test]
    fn isolated_pdf_reader_accepts_text_and_rejects_broken_inputs() {
        let mut bytes = invoice();
        let text = preview("invoice.PDF", &bytes).unwrap();
        assert!(text.contains("Invoice 203: paid"));
        assert!(preview("invoice.pdf", b"%PDF-1.4\nnot a PDF").is_err());
        bytes.resize(8 * 1024 * 1024 + 1, b' ');
        assert!(preview("invoice.pdf", &bytes).is_err());
        assert_eq!(READERS.available_permits(), 2);
    }
}
