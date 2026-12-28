//! Linux broker for pre-mounted SMB3 shares. No mount, shell or network
//! credentials are exposed to the caller.
use super::*;
use rustix::fs::{
    self, AtFlags, CWD, Dir, FileType, Mode, OFlags, ResolveFlags, StatVfsMountFlags, StatxFlags,
};
use std::{
    collections::BTreeMap,
    fs::{File, Metadata},
    io::Read,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::Arc,
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

const MAX_FILE: u64 = 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
static READERS: Semaphore = Semaphore::const_new(8);

#[derive(Clone)]
pub(super) struct Share {
    alias: String,
    key: Arc<Zeroizing<String>>,
    #[cfg(test)]
    fixture: Option<tests::Mount>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    version: u8,
    shares: BTreeMap<String, Binding>,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Binding {
    mountpoint: String,
    source: String,
    username: String,
    binding_sha256: String,
}

fn open_absolute(path: &Path, directory: bool) -> Result<File> {
    if !path.is_absolute() {
        return Err(Error::Denied);
    }
    let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    if directory {
        flags |= OFlags::DIRECTORY;
    }
    let fd = fs::openat2(
        CWD,
        path,
        flags,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
    .map_err(|_| Error::Denied)?;
    Ok(fd.into())
}

fn binding(path: &Path, alias: &str, key: &str) -> Result<Binding> {
    let file = open_absolute(path, false)?;
    let attrs = file.metadata().map_err(|_| Error::Denied)?;
    if !attrs.is_file()
        || attrs.nlink() != 1
        || attrs.mode() & 0o077 != 0
        || !(attrs.uid() == 0 || attrs.uid() == rustix::process::geteuid().as_raw())
    {
        return Err(Error::Denied);
    }
    let mut bytes = Vec::new();
    file.take(65537)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Denied)?;
    if bytes.len() > 65536 {
        return Err(Error::Denied);
    }
    let mut config: Config = serde_json::from_slice(&bytes).map_err(|_| Error::Denied)?;
    if config.version != 1 {
        return Err(Error::Denied);
    }
    let b = config.shares.remove(alias).ok_or(Error::Denied)?;
    let digest = Sha256::digest(key.as_bytes());
    let expected = hex::decode(&b.binding_sha256).map_err(|_| Error::Denied)?;
    if !bool::from(digest.as_slice().ct_eq(expected.as_slice()))
        || config
            .shares
            .values()
            .any(|other| other.binding_sha256.eq_ignore_ascii_case(&b.binding_sha256))
    {
        return Err(Error::Denied);
    }
    if !b.mountpoint.starts_with('/')
        || b.mountpoint == "/"
        || b.mountpoint.contains(['\\', ','])
        || b.mountpoint.chars().any(char::is_whitespace)
        || b.mountpoint[1..]
            .split('/')
            .any(|s| matches!(s, "" | "." | ".."))
        || !b.source.starts_with("//")
        || b.source[2..].split('/').count() != 2
        || b.source[2..]
            .split('/')
            .any(|s| matches!(s, "" | "." | ".."))
        || b.source.chars().any(char::is_whitespace)
        || b.username.is_empty()
        || b.username.eq_ignore_ascii_case("guest")
        || !b
            .username
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b'@'))
    {
        return Err(Error::Denied);
    }
    Ok(b)
}

fn mount_matches(line: &str, mount_id: u64, b: &Binding) -> bool {
    let Some((left, right)) = line.split_once(" - ") else {
        return false;
    };
    let left = left.split_ascii_whitespace().collect::<Vec<_>>();
    let right = right.split_ascii_whitespace().collect::<Vec<_>>();
    if left.len() < 6
        || right.len() != 3
        || left[0].parse::<u64>().ok() != Some(mount_id)
        || left[3] != "/"
        || left[4] != b.mountpoint
        || !left[5].split(',').any(|o| o == "ro")
        || !matches!(right[0], "cifs" | "smb3")
        || right[1] != b.source
    {
        return false;
    }
    let opts = right[2].split(',').collect::<Vec<_>>();
    opts.contains(&"serverino")
        && opts.contains(&"cache=none")
        && opts.contains(&"actimeo=0")
        && opts
            .iter()
            .any(|s| matches!(*s, "vers=3.0" | "vers=3.02" | "vers=3.1.1"))
        && opts
            .iter()
            .any(|s| s.strip_prefix("username=") == Some(b.username.as_str()))
        && !opts
            .iter()
            .any(|s| matches!(*s, "multiuser" | "guest" | "noserverino" | "sec=none"))
}

impl Share {
    fn open_mount(&self, b: &Binding) -> Result<(File, u64)> {
        let file = open_absolute(Path::new(&b.mountpoint), true)?;
        let stamp = fs::statx(&file, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
            .map_err(|_| Error::Denied)?;
        if stamp.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
            return Err(Error::Denied);
        }
        let inspect = || -> Result<_> {
            let flags = fs::fstatvfs(&file).map_err(|_| Error::Denied)?.f_flag;
            let mounts =
                std::fs::read_to_string("/proc/self/mountinfo").map_err(|_| Error::Denied)?;
            Ok((flags.contains(StatVfsMountFlags::RDONLY), mounts))
        };
        #[cfg(not(test))]
        let (readonly, mounts) = inspect()?;
        #[cfg(test)]
        let (readonly, mounts) = match &self.fixture {
            Some(fixture) => fixture.snapshot(stamp.stx_mnt_id),
            None => inspect()?,
        };
        if !readonly
            || !mounts
                .lines()
                .any(|line| mount_matches(line, stamp.stx_mnt_id, b))
        {
            return Err(Error::Denied);
        }
        Ok((file, stamp.stx_mnt_id))
    }

    pub(super) fn new(endpoint: &str, key: &str) -> Result<Self> {
        validate_native_endpoint("smb", endpoint)?;
        if !(32..=256).contains(&key.len()) || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::InvalidInput);
        }
        let alias = endpoint
            .trim_end_matches('/')
            .strip_prefix("smb://")
            .ok_or(Error::InvalidInput)?;
        Ok(Self {
            alias: alias.into(),
            key: Arc::new(Zeroizing::new(key.to_owned())),
            #[cfg(test)]
            fixture: None,
        })
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&File, &Share) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let current = self.clone();
        let permit = READERS.try_acquire().map_err(|_| Error::Unavailable)?;
        let job = tokio::task::spawn_blocking(move || {
            // Keep a permit even when a caller times out and the kernel read
            // outlives the request. Never start unbounded blocked readers.
            let _permit = permit;
            let path = std::env::var_os("OPENEMPLOYEE_SMB_CONFIG");
            #[cfg(test)]
            let path = current
                .fixture
                .as_ref()
                .map(|host| host.config.clone().into_os_string())
                .or(path);
            let path = path.ok_or(Error::Denied)?;
            let path = Path::new(&path);
            let config = binding(path, &current.alias, &current.key)?;
            let (root, mount) = current.open_mount(&config)?;
            let output = work(&root, &current)?;
            let after = binding(path, &current.alias, &current.key)?;
            if config != after || current.open_mount(&after)?.1 != mount {
                return Err(Error::Denied);
            }
            Ok(output)
        });
        tokio::time::timeout(Duration::from_secs(20), job)
            .await
            .map_err(|_| Error::Unavailable)?
            .map_err(|_| Error::Unavailable)?
    }

    pub(super) async fn discover(&self, cursor: Option<&str>) -> Result<Page<Collection>> {
        if cursor.is_some() {
            return Err(Error::InvalidInput);
        }
        self.run(|_, s| {
            Ok(Page {
                items: vec![Collection {
                    id: s.alias.clone(),
                    name: s.alias.clone(),
                }],
                next: None,
            })
        })
        .await
    }

    pub(super) async fn scan(
        &self,
        collection: &str,
        cursor: Option<&str>,
    ) -> Result<Page<Document>> {
        if collection != self.alias {
            return Err(Error::Denied);
        }
        let cursor = cursor.map(str::to_owned);
        self.run(move |root, s| s.scan_root(root, cursor.as_deref()))
            .await
    }

    pub(super) async fn read(&self, collection: &str, id: &str) -> Result<Document> {
        if collection != self.alias {
            return Err(Error::Denied);
        }
        let number = forum::number(id)?;
        self.run(move |root, s| {
            let name = entries(root)?.remove(&number).ok_or(Error::Missing)?;
            s.document(root, number, &name)
        })
        .await
    }

    pub(super) async fn departure(&self, collection: &str, id: &str) -> Result<()> {
        if collection != self.alias {
            return Err(Error::Denied);
        }
        let inode = forum::number(id)?;
        let present = self
            .run(move |root, _| {
                let files = entries(root)?;
                if files != entries(root)? {
                    return Err(Error::CursorExpired);
                }
                Ok(files.contains_key(&inode))
            })
            .await?;
        // Access-based enumeration can hide a file from both passes.
        if present {
            Err(Error::CursorExpired)
        } else {
            Err(Error::Missing)
        }
    }

    fn scan_root(&self, root: &File, cursor: Option<&str>) -> Result<Page<Document>> {
        let files = entries(root)?;
        let attrs = root.metadata().map_err(|_| Error::Unavailable)?;
        let signature = revision(&[
            &self.alias,
            &attrs.dev().to_string(),
            &attrs.ino().to_string(),
            &serde_json::to_string(&files).map_err(|_| Error::Malformed)?,
        ]);
        let start = if let Some(cursor) = cursor {
            let (digest, n): (String, usize) =
                serde_json::from_str(cursor).map_err(|_| Error::CursorExpired)?;
            if digest != signature || n == 0 || !n.is_multiple_of(4) || n >= files.len() {
                return Err(Error::CursorExpired);
            }
            n
        } else {
            0
        };
        let items = files
            .iter()
            .skip(start)
            .take(4)
            .map(|(&ino, name)| self.document(root, ino, name))
            .collect::<Result<Vec<_>>>()?;
        let end = start + items.len();
        if entries(root)? != files {
            return Err(Error::CursorExpired);
        }
        let next = if end < files.len() {
            Some(serde_json::to_string(&(signature, end)).map_err(|_| Error::Malformed)?)
        } else {
            None
        };
        Ok(Page { items, next })
    }

    fn document(&self, root: &File, inode: u64, name: &str) -> Result<Document> {
        let file = open_entry(root, name)?;
        let original = inspect(&file, inode)?;
        let mut bytes = Vec::new();
        (&file)
            .take(MAX_FILE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Unavailable)?;
        if bytes.len() as u64 > MAX_FILE {
            return Err(Error::ResponseTooLarge);
        }
        let current = inspect(&open_entry(root, name)?, inode)?;
        if original.len() != bytes.len() as u64
            || stamp(&original) != stamp(&current)
            || stamp(&original) != stamp(&inspect(&file, inode)?)
        {
            return Err(Error::Unavailable);
        }
        let text = String::from_utf8(bytes).map_err(|_| Error::Malformed)?;
        if text.contains('\0')
            || text.contains(self.key.as_str())
            || name.contains(self.key.as_str())
        {
            return Err(Error::Malformed);
        }
        let id = inode.to_string();
        Ok(Document {
            revision: revision(&[&id, name, &text]),
            collection: self.alias.clone(),
            id,
            title: name.into(),
            text,
            url: None,
            updated_at: original.modified().ok().map(DateTime::from),
            access: Access::Revalidate,
        })
    }
}

fn stamp(m: &Metadata) -> (u64, u64, i64, i64, i64, i64) {
    (
        m.dev(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    )
}

fn inspect(file: &File, inode: u64) -> Result<Metadata> {
    let meta = file.metadata().map_err(|_| Error::Unavailable)?;
    if !meta.is_file() || meta.ino() != inode || meta.nlink() != 1 {
        return Err(Error::Denied);
    }
    if meta.len() > MAX_FILE {
        return Err(Error::ResponseTooLarge);
    }
    Ok(meta)
}

fn open_entry(root: &File, name: &str) -> Result<File> {
    if name.starts_with('.')
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
        || !object::text_extension(name)
    {
        return Err(Error::Denied);
    }
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let resolve = ResolveFlags::BENEATH
        | ResolveFlags::NO_XDEV
        | ResolveFlags::NO_SYMLINKS
        | ResolveFlags::NO_MAGICLINKS;
    Ok(fs::openat2(root, name, flags, Mode::empty(), resolve)
        .map_err(|_| Error::Denied)?
        .into())
}

fn entries(root: &File) -> Result<BTreeMap<u64, String>> {
    let mut out = BTreeMap::new();
    for (n, entry) in Dir::read_from(root).map_err(|_| Error::Denied)?.enumerate() {
        if n >= MAX_ENTRIES + 2 {
            return Err(Error::ResponseTooLarge);
        }
        let entry = entry.map_err(|_| Error::Unavailable)?;
        if !matches!(entry.file_type(), FileType::RegularFile | FileType::Unknown) {
            continue;
        }
        let name = entry.file_name().to_str().map_err(|_| Error::Malformed)?;
        if name.starts_with('.') || !object::text_extension(name) {
            continue;
        }
        if entry.ino() == 0 || out.insert(entry.ino(), name.into()).is_some() {
            return Err(Error::Denied);
        }
    }
    Ok(out)
}
