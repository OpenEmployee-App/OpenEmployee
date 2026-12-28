use super::*;
use std::{
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

const KEY: &str = "dedicated-fixture-binding-for-operator-only";

#[test]
fn smb_does_not_transfer_a_checkpoint_between_share_aliases() {
    let scratch = Scratch::new();
    for n in 0..5 {
        std::fs::write(scratch.0.join(format!("note-{n}.txt")), "Terms").unwrap();
    }
    let root = open_absolute(&scratch.0, true).unwrap();
    let first = Share::new("smb://finance", KEY).unwrap();
    let other = Share::new("smb://payroll", KEY).unwrap();
    let cursor = first.scan_root(&root, None).unwrap().next.unwrap();
    assert_eq!(
        other.scan_root(&root, Some(&cursor)),
        Err(Error::CursorExpired)
    );
}
static COUNT: AtomicU64 = AtomicU64::new(0);

// Only the kernel's read-only flag and mountinfo are synthetic. The SDK
// still reads the operator binding twice and uses the real mount ID, inode,
// directory handles, page checkpoints and file contents.
#[derive(Clone)]
pub(super) struct Mount {
    pub(super) config: PathBuf,
    path: PathBuf,
    reads: Arc<AtomicU64>,
    revoke_at: Arc<AtomicU64>,
}

impl Mount {
    pub(super) fn snapshot(&self, id: u64) -> (bool, String) {
        let n = self.reads.fetch_add(1, Ordering::SeqCst) + 1;
        let readonly = n < self.revoke_at.load(Ordering::SeqCst);
        let info = format!(
            "{id} 1 0:34 / {} ro,nosuid,nodev,noexec - cifs //server/finance ro,vers=3.1.1,username=oe_finance,serverino,cache=none,actimeo=0",
            self.path.display()
        );
        (readonly, info)
    }
}

#[tokio::test]
async fn smb_sdk_reopens_the_bound_share_and_checks_the_mount_after_every_read() {
    let scratch = Scratch::new();
    let mount = Mount {
        config: scratch.0.join("operator.json"),
        path: scratch.0.join("share"),
        reads: Arc::new(AtomicU64::new(0)),
        revoke_at: Arc::new(AtomicU64::new(u64::MAX)),
    };
    std::fs::create_dir(&mount.path).unwrap();
    for n in 0..5 {
        std::fs::write(
            mount.path.join(format!("invoice{n}.txt")),
            format!("Remittance {n}"),
        )
        .unwrap();
    }
    let config = serde_json::json!({"version":1,"shares":{"finance":{
        "source":"//server/finance","mountpoint":mount.path,"username":"oe_finance",
        "binding_sha256":hex::encode(Sha256::digest(KEY.as_bytes()))}}});
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&mount.config)
        .unwrap()
        .write_all(config.to_string().as_bytes())
        .unwrap();
    let mut c = Client::new("smb", "smb://finance", KEY).unwrap();
    let Backend::Smb(share) = &mut c.0 else {
        unreachable!()
    };
    share.fixture = Some(mount.clone());
    assert_eq!(
        c.search("finance", "query", None).await,
        Err(Error::Unsupported)
    );
    let scope = c.discover(None).await.unwrap().items.remove(0);
    assert_eq!(scope.id, "finance");
    let first = c.scan(&scope.id, None).await.unwrap();
    assert_eq!(first.items.len(), 4);
    let last = c.scan(&scope.id, first.next.as_deref()).await.unwrap();
    assert_eq!(last.items.len(), 1);
    assert!(last.next.is_none());
    let item = &last.items[0];
    assert!(item.text.starts_with("Remittance "));
    assert_eq!(c.read(&scope.id, &item.id).await.unwrap(), *item);
    assert_eq!(mount.reads.load(Ordering::SeqCst), 8);
    assert_eq!(
        c.verify_native_departure("finance", &item.id).await,
        Err(Error::CursorExpired)
    );
    let original = mount.path.join(&item.title);
    let renamed = mount.path.join("unsupported.pdf");
    std::fs::rename(&original, &renamed).unwrap();
    assert_eq!(
        c.verify_native_departure("finance", &item.id).await,
        Err(Error::Missing)
    );
    std::fs::rename(&renamed, &original).unwrap();
    mount.revoke_at.store(14, Ordering::SeqCst);
    assert_eq!(c.read(&scope.id, &item.id).await, Err(Error::Denied));
    assert_eq!(mount.reads.load(Ordering::SeqCst), 14);
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "oe-smb-fixture-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn operator_file_is_private_alias_bound_and_cannot_substitute_a_local_directory() {
    let dir = Scratch::new();
    let config = dir.0.join("operator.json");
    let digest = hex::encode(Sha256::digest(KEY.as_bytes()));
    let body = serde_json::json!({"version":1,"shares":{"finance":{"source":"//server/finance","mountpoint":dir.0,
        "username":"oe_finance","binding_sha256":digest}}});
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&config)
        .unwrap();
    file.write_all(body.to_string().as_bytes()).unwrap();
    let owner = binding(&config, "finance", KEY).unwrap();
    assert!(
        Share::new("smb://finance", KEY)
            .unwrap()
            .open_mount(&owner)
            .is_err()
    );
    assert!(binding(&config, "other", KEY).is_err());
    assert!(binding(&config, "finance", "wrong-key").is_err());
    let link = dir.0.join("config-link");
    symlink(&config, &link).unwrap();
    assert!(binding(&link, "finance", KEY).is_err());
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(binding(&config, "finance", KEY).is_err());
}

#[test]
fn matched_kernel_mount_is_read_only_and_pins_source_user_and_cache_mode() {
    let entry = Binding {
        mountpoint: "/mnt/finance".into(),
        source: "//server/finance".into(),
        username: "oe_finance".into(),
        binding_sha256: "unused".into(),
    };
    let line = "72 1 0:34 / /mnt/finance ro,nosuid,nodev,noexec - cifs //server/finance ro,vers=3.1.1,username=oe_finance,serverino,cache=none,actimeo=0";
    assert!(mount_matches(line, 72, &entry));
    for altered in [
        line.replace("72 ", "77 "),
        line.replace("ro,nosuid", "rw,nosuid"),
        line.replace("oe_finance", "other"),
        line.replace("server/finance", "server/private"),
        line.replace("serverino", "noserverino"),
        line.replace("cache=none", "cache=loose"),
        line.replace("cifs", "ext4"),
        format!("{line},multiuser"),
    ] {
        assert!(!mount_matches(&altered, 72, &entry));
    }
}

#[test]
fn text_scans_are_confined_to_direct_regular_files_and_detect_namespace_changes() {
    let scratch = Scratch::new();
    let path = scratch.0.join("share");
    std::fs::create_dir(&path).unwrap();
    let other = scratch.0.join("private.txt");
    std::fs::write(&other, "outside").unwrap();
    symlink(&other, path.join("link.txt")).unwrap();
    std::fs::create_dir(path.join("nested")).unwrap();
    std::fs::write(path.join("nested/inside.txt"), "skip").unwrap();
    std::fs::write(path.join(".hidden.txt"), "skip").unwrap();
    for n in 0..5 {
        std::fs::write(path.join(format!("doc{n}.md")), format!("note {n}")).unwrap();
    }
    let root = open_absolute(&path, true).unwrap();
    let share = Share::new("smb://finance", KEY).unwrap();
    let page = share.scan_root(&root, None).unwrap();
    assert_eq!(page.items.len(), 4);
    let last = share.scan_root(&root, page.next.as_deref()).unwrap();
    assert_eq!(last.items.len(), 1);
    assert!(last.next.is_none());
    assert!(
        page.items
            .iter()
            .chain(&last.items)
            .all(|r| r.text.starts_with("note "))
    );
    for name in [
        "../private.txt",
        "link.txt",
        "/etc/example.txt",
        "nested/inside.txt",
        ".hidden.txt",
    ] {
        assert!(open_entry(&root, name).is_err());
    }
    let first = &page.items[0];
    std::fs::rename(path.join(&first.title), path.join("renamed.txt")).unwrap();
    assert_eq!(
        share.scan_root(&root, page.next.as_deref()),
        Err(Error::CursorExpired)
    );
    let moved = share
        .document(&root, first.id.parse().unwrap(), "renamed.txt")
        .unwrap();
    assert_eq!(moved.id, first.id);
    assert_ne!(moved.revision, first.revision);
    std::fs::hard_link(&other, path.join("alias.txt")).unwrap();
    let inode = std::fs::metadata(&other).unwrap().ino();
    assert_eq!(
        share.document(&root, inode, "alias.txt"),
        Err(Error::Denied)
    );
}

#[tokio::test]
async fn smb_never_accepts_caller_paths_or_another_registered_alias() {
    assert!(Client::new("smb", "smb://finance/path", KEY).is_err());
    let client = Client::new("smb", "smb://finance", KEY).unwrap();
    assert_eq!(client.scan("payroll", None).await, Err(Error::Denied));
    assert_eq!(
        client.read("finance", "../../etc/passwd").await,
        Err(Error::InvalidInput)
    );
    assert_eq!(
        client.read("finance", "document.txt").await,
        Err(Error::InvalidInput)
    );
}
