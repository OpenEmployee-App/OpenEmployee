use super::*;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
    sync::Barrier,
};

struct Fixture {
    root: PathBuf,
    path: PathBuf,
    target: PathBuf,
    approval: String,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("matrix-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let target = root.join("new-bot");
        let path = root.join("preview.json");
        let mut plan = sample();
        plan.output_dir = target.clone();
        let preview = plan.review().unwrap();
        fs::write(
            &path,
            format!("{}\n", serde_json::to_string_pretty(&preview).unwrap()),
        )
        .unwrap();
        Self {
            root,
            path,
            target,
            approval: preview["sha256"].as_str().unwrap().into(),
        }
    }
    fn generate(&self) -> Result<Value> {
        output::execute(&self.path, Some(&self.approval))
    }
    fn check(&self) -> Result<Value> {
        output::execute(&self.path, None)
    }
    fn registration(&self) -> Value {
        serde_json::from_slice(&fs::read(self.target.join(REGISTRATION)).unwrap()).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
fn generation_is_exclusive_and_secrets_are_directional_and_private() {
    let site = Fixture::new();
    let gate = Barrier::new(2);
    let (a, b) = std::thread::scope(|scope| {
        let start = || {
            gate.wait();
            site.generate()
        };
        let a = scope.spawn(start);
        let b = scope.spawn(start);
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a.is_ok(), b.is_ok());
    let generated = a.or(b).unwrap();
    let proof = site.check().unwrap();
    assert_eq!(proof["status"], "verified_offline");
    assert_eq!(fs::metadata(&site.target).unwrap().mode() & 0o777, 0o700);
    assert_eq!(fs::read_dir(&site.target).unwrap().count(), 3);
    for name in [REGISTRATION, RECEIVER, RECEIPT] {
        let meta = fs::symlink_metadata(site.target.join(name)).unwrap();
        assert!(meta.is_file() && meta.nlink() == 1);
        assert_eq!(meta.mode() & 0o777, 0o600);
    }
    let reg = site.registration();
    let inbound = reg["hs_token"].as_str().unwrap();
    let outbound = reg["as_token"].as_str().unwrap();
    assert_eq!(
        proof["receiver"]["receiver_sha256"],
        digest(inbound.as_bytes())
    );
    assert_ne!(
        proof["receiver"]["receiver_sha256"],
        digest(outbound.as_bytes())
    );
    assert!(inbound != outbound);
    assert!(fs::read_to_string(site.target.join(RECEIVER)).unwrap() == inbound);
    let safe_outputs = [
        generated.to_string(),
        proof.to_string(),
        fs::read_to_string(&site.path).unwrap(),
        fs::read_to_string(site.target.join(RECEIPT)).unwrap(),
    ];
    for secret in [inbound, outbound] {
        assert!(secret.len() == 64 && secret.bytes().all(|c| c.is_ascii_hexdigit()));
        assert!(safe_outputs.iter().all(|s| !s.contains(secret)));
    }
    assert!(site.generate().is_err());
    assert!(site.registration() == reg);
    assert_eq!(
        reg["namespaces"],
        json!({"users":[],"aliases":[],"rooms":[]})
    );
    let next = Fixture::new();
    next.generate().unwrap();
    let other = next.registration();
    for key in ["as_token", "hs_token"] {
        assert!(other[key] != inbound && other[key] != outbound);
    }
}

#[test]
fn no_output_on_mismatch_or_untrusted_parent() {
    let site = Fixture::new();
    assert!(output::execute(&site.path, Some("wrong")).is_err());
    assert!(!site.target.exists());
    fs::set_permissions(&site.root, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(site.generate().is_err());
    assert!(!site.target.exists());
    fs::set_permissions(&site.root, fs::Permissions::from_mode(0o700)).unwrap();
    let mut data: Value = serde_json::from_slice(&fs::read(&site.path).unwrap()).unwrap();
    data["review"]["registration"]["namespaces"]["users"] =
        json!([{"regex":".*","exclusive":true}]);
    fs::write(&site.path, serde_json::to_vec_pretty(&data).unwrap()).unwrap();
    assert!(site.generate().is_err());
    assert!(!site.target.exists());
}

#[test]
fn partial_output_and_links_never_get_repaired_or_followed() {
    let site = Fixture::new();
    let other = site.root.join("other");
    fs::DirBuilder::new().mode(0o700).create(&other).unwrap();
    symlink(&other, &site.target).unwrap();
    assert!(site.generate().is_err());
    assert!(site.check().is_err());
    assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
    fs::remove_file(&site.target).unwrap();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&site.target)
        .unwrap();
    fs::write(site.target.join(RECEIVER), "existing").unwrap();
    assert!(site.generate().is_err());
    assert!(site.check().is_err());
    assert!(fs::read_to_string(site.target.join(RECEIVER)).unwrap() == "existing");
    assert!(!site.target.join(REGISTRATION).exists());
}

#[test]
fn offline_check_binds_server_permissions_and_exact_registration() {
    let site = Fixture::new();
    site.generate().unwrap();
    let mut plan = sample();
    plan.server_name = "another.example.org".into();
    plan.output_dir = site.target.clone();
    let changed = site.root.join("other-plan.json");
    fs::write(
        &changed,
        serde_json::to_vec_pretty(&plan.review().unwrap()).unwrap(),
    )
    .unwrap();
    assert!(output::execute(&changed, None).is_err());
    let file = site.target.join(RECEIVER);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(site.check().is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let copy = site.root.join("linked");
    fs::hard_link(&file, &copy).unwrap();
    assert!(site.check().is_err());
    fs::remove_file(copy).unwrap();
    site.check().unwrap();
    let mut reg = site.registration();
    reg["namespaces"]["rooms"] = json!([{"regex":".*","exclusive":false}]);
    fs::write(
        site.target.join(REGISTRATION),
        serde_json::to_vec_pretty(&reg).unwrap(),
    )
    .unwrap();
    let error = site.check().unwrap_err().to_string();
    assert!(!error.contains(reg["hs_token"].as_str().unwrap()));
    assert!(!error.contains(reg["as_token"].as_str().unwrap()));
}
