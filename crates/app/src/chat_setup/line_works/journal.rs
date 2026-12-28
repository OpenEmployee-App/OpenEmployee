//! Durable local fence. A partial record blocks a second write.
use super::{Plan, Result, ensure};
use anyhow::Context;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

pub(super) fn token(path: &Path) -> Result<Zeroizing<String>> {
    let before = fs::symlink_metadata(path)?;
    ensure!(
        before.is_file(),
        "use a regular private LINE WORKS token file"
    );
    let f = File::open(path)?;
    let meta = f.metadata()?;
    ensure!(
        meta.mode() & 0o077 == 0
            && meta.len() <= 16384
            && (before.dev(), before.ino()) == (meta.dev(), meta.ino()),
        "use an unchanged private LINE WORKS token file (0600)"
    );
    let mut s = Zeroizing::new(String::new());
    f.take(16385)
        .read_to_string(&mut s)
        .map_err(|_| anyhow::anyhow!("invalid token file"))?;
    let len = s.trim_end_matches(['\n', '\r']).len();
    ensure!(
        s.len() <= 16384 && len > 0 && s[..len].bytes().all(|c| c.is_ascii_graphic()),
        "invalid token file"
    );
    s.truncate(len);
    Ok(s)
}

pub(super) struct Journal {
    directory: File,
    stem: PathBuf,
}

impl Journal {
    pub(super) fn open(path: &Path, plan: &Plan) -> Result<Self> {
        let folder = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let meta = fs::symlink_metadata(folder)?;
        ensure!(
            meta.is_dir() && meta.mode() & 0o077 == 0,
            "keep all LINE WORKS reviews in one private directory (0700)"
        );
        let directory = File::open(folder)?;
        directory
            .try_lock()
            .context("another setup operation is running; review it before continuing")?;
        let identity = serde_json::to_vec(&(plan.domain_id, plan.bot_name.to_lowercase()))?;
        let name = format!("line-works-{}", hex::encode(Sha256::digest(identity)));
        Ok(Self {
            directory,
            stem: folder.join(name),
        })
    }

    fn write_once(&self, file: &Path, value: &str) -> Result<()> {
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(file)
            .context(
                "an existing or incomplete LINE WORKS record needs review; do not repeat the POST",
            )?;
        writeln!(f, "{value}")?;
        f.sync_all()?;
        self.directory.sync_all()?;
        Ok(())
    }

    pub(super) fn claim(&self, bot: Option<i64>, digest: &str) -> Result<()> {
        let stage = if bot.is_some() {
            "domain.attempt"
        } else {
            "tenant.attempt"
        };
        self.write_once(&self.stem.with_extension(stage), digest)
    }

    pub(super) fn pinned(&self) -> Result<Option<i64>> {
        let path = self.stem.with_extension("bot-id");
        let info = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            info.is_file() && info.len() <= 24 && info.mode() & 0o077 == 0,
            "invalid LINE WORKS identity record"
        );
        let text = fs::read_to_string(path)?;
        let id = text
            .strip_suffix('\n')
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|&v| v > 0)
            .context("incomplete LINE WORKS identity record")?;
        Ok(Some(id))
    }

    pub(super) fn pin(&self, id: i64) -> Result<()> {
        if let Some(prior) = self.pinned()? {
            ensure!(
                prior == id,
                "LINE WORKS bot ID changed; do not act on a replacement bot"
            );
            return Ok(());
        }
        self.write_once(&self.stem.with_extension("bot-id"), &id.to_string())
    }
}
