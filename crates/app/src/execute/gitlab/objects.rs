//! GitLab exposes root entries rather than a root tree ID in REST v4.
//! Construct the ID from the complete, unmodified root listing using Git's
//! object format. SHA-1 here is a Git object identifier, not the policy pin.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha1::Sha1;
use sha2::{Digest, Sha256};

fn git_id(kind: &str, bytes: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(format!("{kind} {}\0", bytes.len()));
    hash.update(bytes);
    hex::encode(hash.finalize())
}

pub(super) fn snapshot(head: &str, entries: &[Value], file: &Value) -> Option<(String, String)> {
    if file["file_path"] != ".gitlab-ci.yml"
        || file["file_name"] != ".gitlab-ci.yml"
        || file["ref"] != head
        || file["commit_id"] != head
        || file["encoding"] != "base64"
    {
        return None;
    }
    let bytes = STANDARD
        .decode(file["content"].as_str()?.replace(['\n', '\r'], ""))
        .ok()?;
    let digest = hex::encode(Sha256::digest(&bytes));
    let blob = git_id("blob", &bytes);
    if bytes.is_empty()
        || bytes.len() > 256_000
        || file["size"] != bytes.len()
        || file["content_sha256"] != digest
        || file["blob_id"] != blob
    {
        return None;
    }
    let mut root = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut found = false;
    for entry in entries {
        let name = entry["name"].as_str()?;
        if name.is_empty()
            || name.contains(['\0', '/', '\u{fffd}'])
            || matches!(name, "." | "..")
            || entry["path"] != name
            || !names.insert(name)
        {
            return None;
        }
        let id = oid(&entry["id"])?;
        let (mode, suffix) = match (entry["type"].as_str()?, entry["mode"].as_str()?) {
            ("tree", "040000") => ("40000", "/"),
            ("blob", m @ ("100644" | "100755" | "120000")) => (m, ""),
            ("commit", "160000") => ("160000", ""),
            _ => return None,
        };
        if name == ".gitlab-ci.yml" {
            if id != blob || !matches!(mode, "100644" | "100755") {
                return None;
            }
            found = true;
        }
        let mut data = format!("{mode} {name}\0").into_bytes();
        data.extend(hex::decode(id).ok()?);
        root.insert(format!("{name}{suffix}"), data);
    }
    let payload: Vec<_> = root.into_values().flatten().collect();
    found.then(|| (git_id("tree", &payload), digest))
}
