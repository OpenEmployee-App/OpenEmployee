//! One durable local attempt per data center, organization and bot name.
//! The operator must retain and share this directory across invocations.
use super::{Plan, provider::Bot};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

fn read(path: &Path, limit: u64, private: bool) -> Result<Zeroizing<Vec<u8>>> {
    let before = fs::symlink_metadata(path)?;
    ensure!(before.is_file(), "expected a regular Cliq setup file");
    let file = File::open(path)?;
    let meta = file.metadata()?;
    ensure!(
        (meta.dev(), meta.ino()) == (before.dev(), before.ino())
            && meta.len() <= limit
            && (!private || meta.mode() & 0o077 == 0),
        "check file size and permissions; keep token and journal files private (0600)"
    );
    let mut bytes = Zeroizing::new(vec![]);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        !bytes.is_empty() && bytes.len() as u64 <= limit,
        "invalid Cliq setup file length"
    );
    Ok(bytes)
}

pub(super) fn token(path: &Path) -> Result<Zeroizing<String>> {
    let bytes = read(path, 16384, true)?;
    let raw = std::str::from_utf8(&bytes)
        .map_err(|_| anyhow::anyhow!("invalid Zoho token file"))?
        .trim_end_matches(['\n', '\r']);
    ensure!(
        !raw.is_empty() && raw.bytes().all(|c| c.is_ascii_graphic()),
        "invalid Zoho access token"
    );
    Ok(Zeroizing::new(raw.to_owned()))
}

pub(super) struct Journal {
    dir: File,
    stem: PathBuf,
    pub plan: Plan,
    pub digest: String,
}

impl Journal {
    pub(super) fn open(path: &Path) -> Result<Self> {
        let folder = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let meta = fs::symlink_metadata(folder)?;
        ensure!(
            meta.is_dir() && meta.mode() & 0o077 == 0,
            "keep the original preview in a private directory (0700)"
        );
        let dir = File::open(folder)?;
        dir.try_lock()
            .context("another Cliq setup is using this directory")?;
        let bytes = read(path, 32768, false)?;
        let mut supplied: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid Cliq preview"))?;
        let plan: Plan = serde_json::from_value(
            supplied
                .pointer_mut("/review/plan")
                .context("missing Cliq plan")?
                .take(),
        )
        .map_err(|_| anyhow::anyhow!("invalid Cliq review fields"))?;
        let expected = plan.review()?;
        ensure!(
            bytes.strip_suffix(b"\n").unwrap_or(&bytes) == serde_json::to_vec_pretty(&expected)?,
            "preview changed; review a fresh Cliq plan"
        );
        let digest = expected["sha256"]
            .as_str()
            .context("missing Cliq approval digest")?
            .to_owned();
        let identity =
            serde_json::to_vec(&(plan.region, &plan.organization_id, plan.name.to_lowercase()))?;
        let stem = folder.join(format!(
            "zoho-cliq-{}",
            hex::encode(Sha256::digest(identity))
        ));
        let instance = Self {
            dir,
            stem,
            plan,
            digest,
        };
        let claim = instance.stem.with_extension("attempt");
        if claim.try_exists()? {
            ensure!(
                read(&claim, 128, true)?.as_slice() == instance.digest.as_bytes(),
                "an incomplete or different Cliq attempt exists; inspect the original plan"
            );
        }
        Ok(instance)
    }

    fn write_once(&self, extension: &str, bytes: &[u8]) -> Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(self.stem.with_extension(extension))
            .context("could not reserve this Cliq registration; use check before proceeding")?;
        file.write_all(bytes)?;
        file.sync_all()?;
        self.dir.sync_all()?;
        Ok(())
    }

    pub(super) fn claim(&self) -> Result<()> {
        self.write_once("attempt", self.digest.as_bytes())
    }

    pub(super) fn pinned(&self) -> Result<Option<Bot>> {
        let path = self.stem.with_extension("identity");
        if !path.try_exists()? {
            return Ok(None);
        }
        let bytes = read(&path, 1024, true)?;
        let (digest, bot): (String, Bot) = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("incomplete Cliq identity record"))?;
        ensure!(
            digest == self.digest,
            "check the original Cliq registration plan"
        );
        Ok(Some(bot))
    }

    pub(super) fn pin(&self, bot: &Bot) -> Result<()> {
        if let Some(prior) = self.pinned()? {
            ensure!(&prior == bot, "the bot ID or permanent unique name changed");
            return Ok(());
        }
        self.write_once("identity", &serde_json::to_vec(&(&self.digest, bot))?)
    }
}
