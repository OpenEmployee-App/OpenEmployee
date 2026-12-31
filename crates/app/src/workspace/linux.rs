use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, ensure};
use serde::Deserialize;
use tokio::{fs, process::Command};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Image {
    base_image: PathBuf,
    disk_root: PathBuf,
    memory_mib: u32,
    vcpus: u32,
    #[serde(default = "default_qemu_user")]
    qemu_user: String,
}

#[derive(Deserialize)]
struct ImageInfo {
    format: String,
    #[serde(rename = "backing-filename")]
    backing_file: Option<PathBuf>,
}

impl Image {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let mut image: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        ensure!(
            (256..=65_536).contains(&image.memory_mib) && (1..=64).contains(&image.vcpus),
            "invalid Linux workspace memory or CPU limit"
        );
        ensure!(
            valid_qemu_user(&image.qemu_user),
            "invalid Linux workspace QEMU user"
        );
        image.base_image = image
            .base_image
            .canonicalize()
            .context("open the approved base image")?;
        let base = image.base_image.metadata()?;
        ensure!(
            base.is_file() && base.permissions().readonly(),
            "the base image must be a read-only regular file"
        );
        image.disk_root = image
            .disk_root
            .canonicalize()
            .context("open the operator's workspace disk directory")?;
        ensure!(
            image.disk_root.is_dir() && !image.base_image.starts_with(&image.disk_root),
            "keep the base image outside the workspace disk directory"
        );
        Ok(image)
    }

    pub async fn define(&self, seat: Uuid) -> anyhow::Result<()> {
        let name = domain_name(seat);
        let disk = self.disk_root.join(format!("{name}.qcow2"));
        grant_qemu_traverse(&self.disk_root, &self.qemu_user).await?;
        let base = info(&self.base_image).await?;
        ensure!(
            base.format == "qcow2" && base.backing_file.is_none(),
            "the approved image must be a standalone qcow2 file"
        );
        if !fs::try_exists(&disk).await? {
            let stage = self
                .disk_root
                .join(format!(".disk-{}.qcow2", Uuid::new_v4().simple()));
            let outcome = async {
                qemu_img(&[
                    "create",
                    "-f",
                    "qcow2",
                    "-F",
                    "qcow2",
                    "-b",
                    utf8(&self.base_image)?,
                    utf8(&stage)?,
                ])
                .await?;
                // qemu-img inherits the service umask. Publish the seat's
                // writable disk only after removing group and world access.
                fs::set_permissions(&stage, std::fs::Permissions::from_mode(0o600)).await?;
                grant_qemu_access(&stage, &self.qemu_user).await?;
                fs::File::open(&stage).await?.sync_all().await?;
                match fs::hard_link(&stage, &disk).await {
                    Ok(()) => (),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
                    Err(error) => return Err(error.into()),
                }
                fs::File::open(&self.disk_root).await?.sync_all().await?;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            let _ = fs::remove_file(&stage).await;
            outcome?;
        }
        ensure!(
            fs::symlink_metadata(&disk).await?.is_file(),
            "workspace disk must be a regular file"
        );
        let existing = info(&disk).await?;
        ensure!(
            existing.format == "qcow2"
                && existing.backing_file.as_deref() == Some(&self.base_image),
            "workspace disk does not use the configured base image"
        );
        // Repair access on disks created by an older controller or after a
        // host ACL reset before asking libvirt to open the domain.
        grant_qemu_access(&disk, &self.qemu_user).await?;
        let xml = domain_xml(&name, &disk, self.memory_mib, self.vcpus)?;
        let staged = self
            .disk_root
            .join(format!(".domain-{}.xml", Uuid::new_v4().simple()));
        let mut out = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&staged)
            .await?;
        use tokio::io::AsyncWriteExt;
        out.write_all(xml.as_bytes()).await?;
        out.sync_all().await?;
        let define = super::virsh(&["define", utf8(&staged)?]).await;
        let _ = fs::remove_file(&staged).await;
        define?;
        Ok(())
    }
}

fn default_qemu_user() -> String {
    "libvirt-qemu".to_owned()
}

fn valid_qemu_user(user: &str) -> bool {
    !user.is_empty()
        && user
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

async fn grant_qemu_access(path: &Path, user: &str) -> anyhow::Result<()> {
    let entry = format!("u:{user}:rw");
    let output = Command::new("setfacl")
        .args(["-m", entry.as_str()])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(10), output).await??;
    ensure!(
        output.status.success(),
        "setfacl could not grant {user} access to the workspace disk"
    );
    Ok(())
}

async fn grant_qemu_traverse(path: &Path, user: &str) -> anyhow::Result<()> {
    let entry = format!("u:{user}:--x");
    let output = Command::new("setfacl")
        .args(["-m", entry.as_str()])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(10), output).await??;
    ensure!(
        output.status.success(),
        "setfacl could not grant {user} traversal of the workspace disk directory"
    );
    Ok(())
}

pub fn domain_name(seat: Uuid) -> String {
    format!("openemployee-{}", seat.simple())
}

fn utf8(path: &Path) -> anyhow::Result<&str> {
    path.to_str()
        .context("libvirt workspace paths must be UTF-8")
}

fn escaped(path: &str) -> String {
    path.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\'', "&apos;")
        .replace('"', "&quot;")
}

fn domain_xml(name: &str, disk: &Path, memory_mib: u32, vcpus: u32) -> anyhow::Result<String> {
    let disk = escaped(utf8(disk)?);
    Ok(format!(
        r#"<domain type="kvm">
  <name>{name}</name>
  <memory unit="MiB">{memory_mib}</memory>
  <vcpu>{vcpus}</vcpu>
  <os><type arch="x86_64" machine="q35">hvm</type><boot dev="hd"/></os>
  <features><acpi/><apic/></features>
  <cpu mode="host-passthrough"/>
  <on_poweroff>destroy</on_poweroff>
  <on_reboot>restart</on_reboot>
  <on_crash>destroy</on_crash>
  <devices>
    <disk type="file" device="disk">
      <driver name="qemu" type="qcow2" cache="none"/>
      <source file="{disk}"/>
      <target dev="vda" bus="virtio"/>
    </disk>
    <channel type="unix">
      <target type="virtio" name="org.qemu.guest_agent.0"/>
    </channel>
    <video><model type="none"/></video>
    <memballoon model="virtio"/>
  </devices>
</domain>"#
    ))
}

async fn info(path: &Path) -> anyhow::Result<ImageInfo> {
    let output = qemu_img(&["info", "--output=json", utf8(path)?]).await?;
    Ok(serde_json::from_slice(&output)?)
}

async fn qemu_img(args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let process = Command::new("qemu-img")
        .env("LC_ALL", "C")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(20), process).await??;
    ensure!(
        out.status.success() && out.stdout.len() <= 64_000,
        "the workspace disk command failed"
    );
    Ok(out.stdout)
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;

    #[test]
    fn generated_domain_defines_only_its_disk_and_guest_agent() {
        let seat = Uuid::from_u128(100);
        let xml = domain_xml(
            &domain_name(seat),
            Path::new("/vm/disks/a&b\".qcow2"),
            1024,
            2,
        )
        .unwrap();
        assert!(xml.contains("/vm/disks/a&amp;b&quot;.qcow2"));
        assert!(xml.contains("org.qemu.guest_agent.0"));
        for external_device in ["<interface", "<graphics", "<filesystem", "<hostdev"] {
            assert!(!xml.contains(external_device), "{external_device}");
        }
    }

    #[test]
    fn qemu_user_accepts_only_a_local_account_name() {
        assert!(valid_qemu_user("libvirt-qemu"));
        assert!(valid_qemu_user("qemu_1"));
        assert!(!valid_qemu_user(""));
        assert!(!valid_qemu_user("libvirt qemu"));
        assert!(!valid_qemu_user("/usr/bin/qemu"));
    }
}
