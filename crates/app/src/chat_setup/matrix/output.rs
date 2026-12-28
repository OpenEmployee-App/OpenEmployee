use super::{Plan, RECEIPT, RECEIVER, REGISTRATION, digest};
use anyhow::{Context, Result, ensure};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    fs::{self, File, Metadata, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

fn private(meta: &Metadata, mode: u32) -> Result<()> {
    ensure!(
        meta.mode() & 0o7777 == mode,
        "use mode 0700 for Matrix setup directories and 0600 for generated files"
    );
    #[cfg(target_os = "linux")]
    ensure!(
        meta.uid() == fs::metadata("/proc/self")?.uid(),
        "Matrix setup files must belong to the current operator"
    );
    Ok(())
}

struct Directory {
    handle: File,
    #[cfg(not(target_os = "linux"))]
    path: PathBuf,
}

impl Directory {
    fn open(path: &Path) -> Result<Self> {
        ensure!(
            fs::canonicalize(path)? == path,
            "do not use symlinks in Matrix setup paths"
        );
        let before = fs::symlink_metadata(path)?;
        ensure!(before.is_dir(), "expected a private Matrix setup directory");
        let handle = File::open(path)?;
        let after = handle.metadata()?;
        ensure!(
            (before.dev(), before.ino()) == (after.dev(), after.ino()),
            "setup directory changed"
        );
        private(&after, 0o700)?;
        Ok(Self {
            handle,
            #[cfg(not(target_os = "linux"))]
            path: path.into(),
        })
    }

    // On the supported Linux host bind all file operations to the directory
    // that was inspected, even if a path component changes after validation.
    fn child(&self, name: &OsStr) -> PathBuf {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            PathBuf::from(format!("/proc/self/fd/{}", self.handle.as_raw_fd())).join(name)
        }
        #[cfg(not(target_os = "linux"))]
        self.path.join(name)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> Result<()> {
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(self.child(name.as_ref()))?;
        let meta = f.metadata()?;
        private(&meta, 0o600)?;
        ensure!(
            meta.is_file() && meta.nlink() == 1,
            "expected one new private Matrix file"
        );
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    }
}

fn read(path: &Path, secret: bool) -> Result<Zeroizing<Vec<u8>>> {
    let before = fs::symlink_metadata(path)?;
    ensure!(
        before.is_file() && before.len() <= 65536,
        "use a bounded regular Matrix configuration file"
    );
    let file = File::open(path)?;
    let after = file.metadata()?;
    ensure!(
        (before.dev(), before.ino()) == (after.dev(), after.ino()),
        "Matrix file changed"
    );
    if secret {
        private(&after, 0o600)?;
        ensure!(after.nlink() == 1, "do not hard-link private Matrix files");
    }
    let mut bytes = Zeroizing::new(vec![]);
    file.take(65537).read_to_end(&mut bytes)?;
    ensure!(
        !bytes.is_empty() && bytes.len() <= 65536,
        "invalid Matrix file length"
    );
    Ok(bytes)
}

pub(super) fn load(path: &Path) -> Result<(Plan, String)> {
    let bytes = read(path, false)?;
    let mut supplied: Value =
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid Matrix preview"))?;
    let plan: Plan = serde_json::from_value(
        supplied
            .pointer_mut("/review/plan")
            .context("missing Matrix plan")?
            .take(),
    )
    .map_err(|_| anyhow::anyhow!("invalid Matrix setup fields"))?;
    let expected = plan.review()?;
    ensure!(
        bytes.strip_suffix(b"\n").unwrap_or(&bytes) == serde_json::to_vec_pretty(&expected)?,
        "Matrix preview changed; review the exact configuration again"
    );
    Ok((
        plan,
        expected["sha256"]
            .as_str()
            .context("missing digest")?
            .to_owned(),
    ))
}

#[derive(Serialize)]
struct Registration<'a> {
    #[serde(flatten)]
    configuration: Value,
    as_token: &'a str,
    hs_token: &'a str,
}

fn registration(plan: &Plan, outbound: &str, inbound: &str) -> Result<Zeroizing<Vec<u8>>> {
    // A JSON object is also a YAML mapping. Only the receiver needs the
    // inbound token separately; never emit either credential in a receipt.
    let object = Registration {
        configuration: plan.registration(),
        as_token: outbound,
        hs_token: inbound,
    };
    Ok(Zeroizing::new(serde_json::to_vec_pretty(&object)?))
}

fn token() -> Result<Zeroizing<String>> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    SystemRandom::new()
        .fill(bytes.as_mut())
        .map_err(|_| anyhow::anyhow!("OS randomness unavailable"))?;
    Ok(Zeroizing::new(hex::encode(bytes.as_slice())))
}

fn receipt(approval: &str, registration: &[u8], receiver: &[u8]) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec_pretty(&json!({
        "version":1,"review_sha256":approval,
        "registration_sha256":digest(registration),"receiver_sha256":digest(receiver),
    }))?)
}

fn valid_token(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn verify(plan: &Plan, approval: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Credentials<'a> {
        as_token: &'a str,
        hs_token: &'a str,
    }
    let dir = Directory::open(&plan.output_dir)?;
    let config = read(&dir.child(REGISTRATION.as_ref()), true)?;
    let inbound = read(&dir.child(RECEIVER.as_ref()), true)?;
    let proof = read(&dir.child(RECEIPT.as_ref()), true)?;
    let tokens: Credentials<'_> = serde_json::from_slice(&config)
        .map_err(|_| anyhow::anyhow!("invalid Matrix credentials"))?;
    ensure!(
        valid_token(tokens.as_token)
            && valid_token(tokens.hs_token)
            && tokens.as_token != tokens.hs_token
            && tokens.hs_token.as_bytes() == inbound.as_slice(),
        "the Matrix credential pair does not match"
    );
    ensure!(
        registration(plan, tokens.as_token, tokens.hs_token)?.as_slice() == config.as_slice()
            && receipt(approval, &config, &inbound)? == proof.as_slice(),
        "Matrix output differs from the reviewed registration"
    );
    Ok(digest(&inbound))
}

fn generate(plan: &Plan, approval: &str, parent: &Directory) -> Result<()> {
    let name = plan
        .output_dir
        .file_name()
        .context("missing output directory name")?;
    // Exclusive creation is the reservation. A partial run remains fenced:
    // never fill in an existing directory or silently replace either key.
    fs::DirBuilder::new()
        .mode(0o700)
        .create(parent.child(name))
        .context(
            "choose a new output directory; never overwrite an existing Matrix registration",
        )?;
    parent.handle.sync_all()?;
    let directory = Directory::open(&plan.output_dir)?;
    let outbound = token()?;
    let inbound = token()?;
    ensure!(outbound != inbound, "Matrix token generation failed");
    let data = registration(plan, &outbound, &inbound)?;
    directory.write(RECEIVER, inbound.as_bytes())?;
    directory.write(REGISTRATION, &data)?;
    directory.write(RECEIPT, &receipt(approval, &data, inbound.as_bytes())?)?;
    directory.handle.sync_all()?;
    Ok(())
}

pub(super) fn execute(path: &Path, confirm: Option<&str>) -> Result<Value> {
    let (plan, approval) = load(path)?;
    let parent = Directory::open(
        plan.output_dir
            .parent()
            .context("missing Matrix setup parent")?,
    )?;
    if let Some(confirm) = confirm {
        ensure!(
            approval == confirm,
            "confirmation differs from the Matrix review"
        );
        generate(&plan, &approval, &parent)?;
    }
    let verifier = verify(&plan, &approval)?;
    Ok(
        json!({"status":if confirm.is_some(){"generated_offline"}else{"verified_offline"},
        "sender":plan.mxid(),"service_id":plan.service_id,"sha256":approval,"output_dir":plan.output_dir,
        "receiver":{"server_name":plan.server_name,"service_id":plan.service_id,"service_url":plan.service_url,
           "sender_localpart":plan.sender_localpart,"receiver_sha256":verifier},
        "activation":"Not checked. A homeserver administrator must load the registration."}),
    )
}
