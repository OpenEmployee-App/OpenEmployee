use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use openemployee_domain::browser::{Form, PAGE_BYTES};

fn inspector(page: &[u8]) -> String {
    format!(
        r#"<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; base-uri 'none'; form-action 'none'"><body><script>
{}
const html = new TextDecoder().decode(Uint8Array.from(atob('{}'), c => c.charCodeAt(0)));
const output = new TextEncoder().encode(JSON.stringify(inspectForms(html)));
document.body.textContent = output.length > 32768 ? 'W10=' : btoa(String.fromCharCode(...output));
</script></body>"#,
        include_str!("forms.js"),
        STANDARD.encode(page)
    )
}

pub(super) fn inspect(page: &[u8]) -> anyhow::Result<Output> {
    ensure!((1..=PAGE_BYTES).contains(&page.len()) && std::str::from_utf8(page).is_ok());
    let root = Path::new(ROOT);
    let metadata = root.symlink_metadata()?;
    ensure!(metadata.is_dir() && metadata.uid() == 0 && metadata.mode() & 0o022 == 0);
    let scratch = root.join(format!("browser-{}", Uuid::new_v4().simple()));
    fs::DirBuilder::new().mode(0o711).create(&scratch)?;
    let result = (|| -> anyhow::Result<Output> {
        let document = scratch.join("snapshot.html");
        readonly(&document, &inspector(page))?;
        let output = Command::new("/usr/bin/prlimit")
            .args([
                "--cpu=12",
                "--fsize=8388608",
                "--nproc=256",
                "--",
                "/usr/bin/timeout",
                "-k",
                "1s",
                "15s",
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
                "--tmpfs",
                "/dev/shm",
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
                "--ro-bind",
                document.to_str().context("snapshot path")?,
                "/snapshot.html",
                "--chdir",
                "/tmp",
                "--setenv",
                "HOME",
                "/tmp",
                "--setenv",
                "PATH",
                "/usr/bin",
                "/usr/bin/chromium",
                "--headless",
                "--disable-background-networking",
                "--disable-gpu",
                "--no-first-run",
                "--user-data-dir=/tmp/profile",
                "--dump-dom",
                "file:///snapshot.html",
            ])
            .env_clear()
            .uid(COMPUTE_UID)
            .gid(COMPUTE_UID)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()?;
        ensure!(output.status.success() && output.stdout.len() <= 96_000);
        let body = std::str::from_utf8(&output.stdout)?
            .split_once("<body>")
            .context("no browser result")?
            .1
            .split_once("</body>")
            .context("incomplete browser result")?
            .0;
        let bytes = STANDARD.decode(body.trim())?;
        let forms: Vec<Form> = serde_json::from_slice(&bytes)?;
        ensure!(forms.len() <= 64 && bytes.len() <= 32_768);
        Ok(Output {
            exit_code: 0,
            stdout: serde_json::to_string(&forms)?,
            stderr: String::new(),
        })
    })();
    fs::remove_dir_all(scratch)?;
    result
}
