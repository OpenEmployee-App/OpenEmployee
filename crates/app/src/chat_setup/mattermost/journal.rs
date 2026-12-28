//! One durable, exclusive claim per server and username, across operators.
use super::*;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use zeroize::Zeroizing;

pub(super) fn read_private(path: &Path, limit: u64) -> Result<Zeroizing<Vec<u8>>> {
    let before = fs::symlink_metadata(path)?;
    ensure!(before.is_file(), "expected a regular file, not a link");
    let file = File::open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && (before.dev(), before.ino()) == (meta.dev(), meta.ino())
            && meta.mode() & 0o077 == 0
            && meta.len() <= limit,
        "use an unchanged private file (mode 0600 or 0400)"
    );
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        !bytes.is_empty() && bytes.len() as u64 <= limit,
        "invalid private file length"
    );
    Ok(bytes)
}

pub(super) struct Journal {
    directory: PathBuf,
    attempt: PathBuf,
    receipt: PathBuf,
}

impl Journal {
    pub(super) fn open(args: &CreateBot) -> Result<Self> {
        let directory = &args.journal_dir;
        let meta = fs::symlink_metadata(directory)?;
        ensure!(
            directory.is_absolute() && meta.is_dir() && meta.mode() & 0o077 == 0,
            "use one existing private absolute journal directory (mode 0700)"
        );
        let key = digest(&json!([args.approved_server, args.username]))?;
        Ok(Self {
            directory: directory.clone(),
            attempt: directory.join(format!("mattermost-{key}.attempt.json")),
            receipt: directory.join(format!("mattermost-{key}.identity.json")),
        })
    }

    fn write_once(&self, path: &Path, data: &Value) -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .context("could not reserve the journal entry; keep any prior attempt and recheck")?;
        file.write_all(&serde_json::to_vec_pretty(data)?)?;
        file.sync_all()?;
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }

    pub(super) fn reserve(&self, review: &Value) -> Result<()> {
        self.write_once(&self.attempt, review)
    }

    pub(super) fn attempted(&self, review: &Value) -> Result<bool> {
        if !self.attempt.try_exists()? {
            ensure!(
                !self.receipt.try_exists()?,
                "missing Mattermost attempt; do not resubmit"
            );
            return Ok(false);
        }
        let prior = read_private(&self.attempt, 32 * 1024)?;
        ensure!(
            prior.as_slice() == serde_json::to_vec_pretty(review)?,
            "a different or incomplete attempt exists for that name; reconcile with the original settings"
        );
        Ok(true)
    }

    // Save the server identity separately so a renamed or replaced user
    // cannot be mistaken for the original on a later read-back.
    pub(super) fn identify(&self, approval: &str, user_id: &str) -> Result<()> {
        let entry = json!({"create_sha256":approval,"user_id":user_id});
        if self.receipt.try_exists()? {
            let prior = read_private(&self.receipt, 1024)?;
            ensure!(
                prior.as_slice() == serde_json::to_vec_pretty(&entry)?,
                "the observed bot differs from the journaled account"
            );
            return Ok(());
        }
        self.write_once(&self.receipt, &entry)
    }
}
