//! Operator OAuth only. The credential used for setup and credentials Zoom may
//! return for the created app are never part of an OpenEmployee connection.
use super::{Access, Plan, ROOT, opaque_id};
use anyhow::{Context, Result, ensure};
use reqwest::{Client, RequestBuilder, StatusCode, header};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use zeroize::Zeroizing;

const UNCERTAIN: &str = "Zoom app creation unconfirmed. Do not repeat creation. Find the app in Marketplace > Developer > Created apps, then run zoom check with its app ID.";

fn file(path: &Path, limit: u64, private: bool) -> Result<Zeroizing<Vec<u8>>> {
    let meta = fs::symlink_metadata(path).context("cannot access setup file")?;
    ensure!(
        meta.is_file() && meta.len() <= limit && (!private || meta.mode() & 0o077 == 0),
        "expected a bounded regular setup file; keep OAuth tokens private (0600)"
    );
    let file = File::open(path).context("cannot open setup file")?;
    let pinned = file.metadata()?;
    ensure!(
        pinned.dev() == meta.dev()
            && pinned.ino() == meta.ino()
            && (!private || pinned.mode() & 0o077 == 0),
        "setup file changed while opening"
    );
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        !bytes.is_empty() && bytes.len() as u64 <= limit,
        "invalid setup file size"
    );
    Ok(bytes)
}

struct Review {
    plan: Plan,
    request: Value,
    digest: String,
    marker: PathBuf,
}

impl Review {
    fn open(path: &Path) -> Result<Self> {
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let meta = fs::symlink_metadata(dir)?;
        ensure!(
            meta.is_dir() && meta.mode() & 0o077 == 0,
            "store the preview in a private setup directory (0700)"
        );
        let bytes = file(path, 64 * 1024, false)?;
        let mut saved: Value =
            serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid Zoom preview"))?;
        let input = saved
            .pointer_mut("/review/plan")
            .context("missing Zoom plan")?
            .take();
        let plan: Plan =
            serde_json::from_value(input).map_err(|_| anyhow::anyhow!("invalid Zoom plan"))?;
        let mut expected = plan.preview()?;
        ensure!(
            bytes.strip_suffix(b"\n").unwrap_or(&bytes) == serde_json::to_vec_pretty(&expected)?,
            "Zoom preview changed; review fresh preview output"
        );
        let identity = serde_json::to_vec(&(&plan.account_id, plan.app.app_name.to_lowercase()))?;
        let marker = dir.join(format!(
            "zoom-{}.attempt",
            hex::encode(Sha256::digest(identity))
        ));
        Ok(Self {
            plan,
            request: expected["review"]["request"].take(),
            digest: expected["sha256"]
                .as_str()
                .context("missing digest")?
                .to_owned(),
            marker,
        })
    }

    // One attempt per account and name in this directory. Flushing both the
    // intent and the directory entry precedes the creation request.
    fn reserve(&self) -> Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&self.marker)
            .context(
                "cannot reserve Zoom app creation; check for an existing attempt before proceeding",
            )?;
        writeln!(file, "{}", self.digest)?;
        file.sync_all()?;
        File::open(self.marker.parent().context("missing setup directory")?)?.sync_all()?;
        Ok(())
    }
}

#[derive(Deserialize)]
struct Profile {
    id: String,
    account_id: String,
    status: String,
}

#[derive(Deserialize)]
struct Validation {
    ok: bool,
    error: Option<String>,
    errors: Option<Vec<Value>>,
}

#[derive(Deserialize)]
struct Created {
    app_id: String,
    app_name: String,
    app_type: Option<String>,
}

#[derive(Deserialize)]
struct Details {
    app_id: String,
    app_name: String,
    app_status: String,
}

#[derive(Deserialize)]
struct Export {
    manifest: Value,
}

async fn response<T: DeserializeOwned>(request: RequestBuilder, status: StatusCode) -> Option<T> {
    let mut reply = request.send().await.ok()?;
    if reply.status() != status {
        return None;
    }
    let mut data = Zeroizing::new(Vec::new());
    while let Some(chunk) = reply.chunk().await.ok()? {
        if data.len() + chunk.len() > 256 * 1024 {
            return None;
        }
        data.extend_from_slice(&chunk);
    }
    // Ignore unneeded response fields (notably both client secrets). No
    // remote error payloads, response headers or serde errors reach the CLI.
    serde_json::from_slice(&data).ok()
}

struct Session<'a> {
    client: Client,
    root: &'a str,
    token: Zeroizing<String>,
}

impl<'a> Session<'a> {
    async fn connect(path: &Path, plan: &Plan, root: &'a str) -> Result<Self> {
        ensure!(
            root == ROOT
                || (cfg!(test)
                    && root
                        .strip_prefix("http://127.0.0.1:")
                        .is_some_and(|v| v.parse::<u16>().is_ok_and(|p| p > 0))),
            "invalid Zoom API origin"
        );
        let raw = file(path, 16 * 1024, true)?;
        let value = std::str::from_utf8(&raw)
            .map_err(|_| anyhow::anyhow!("invalid Zoom OAuth token"))?
            .trim_end_matches(['\n', '\r']);
        ensure!(
            !value.is_empty() && value.bytes().all(|c| c.is_ascii_graphic()),
            "invalid Zoom OAuth token"
        );
        let token = Zeroizing::new(value.to_owned());
        let auth = Zeroizing::new(format!("Bearer {value}"));
        let mut bearer = header::HeaderValue::from_str(&auth)
            .map_err(|_| anyhow::anyhow!("invalid Zoom OAuth token"))?;
        bearer.set_sensitive(true);
        let mut headers = header::HeaderMap::new();
        headers.insert(header::AUTHORIZATION, bearer);
        let client = Client::builder()
            .https_only(root == ROOT)
            .default_headers(headers)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .timeout(Duration::from_secs(12))
            .build()
            .map_err(|_| anyhow::anyhow!("cannot build Zoom client"))?;
        let identity: Profile = response(client.get(format!("{root}/users/me")), StatusCode::OK)
            .await
            .context("cannot verify the Zoom operator")?;
        ensure!(
            identity.id == plan.operator_id
                && identity.account_id == plan.account_id
                && identity.status == "active",
            "Zoom operator or account does not match the active identity in the preview"
        );
        Ok(Self {
            client,
            root,
            token,
        })
    }

    async fn matches(&self, id: &str, review: &Review) -> Option<()> {
        if !opaque_id(id) || id == self.token.as_str() {
            return None;
        }
        let url = format!("{}/marketplace/apps/{id}", self.root);
        let details: Details = response(self.client.get(&url), StatusCode::OK).await?;
        if details.app_id != id
            || details.app_name != review.plan.app.app_name
            || details.app_status != "UNPUBLISHED"
        {
            return None;
        }
        let export: Export =
            response(self.client.get(format!("{url}/manifest")), StatusCode::OK).await?;
        // Exact comparison by JSON value: no extra scopes, features, redirects,
        // or unreviewed changes. Unknown server defaults require manual review.
        (export.manifest == review.request["manifest"]).then_some(())
    }
}

fn result(status: &str, id: &str, review: &Review) -> Value {
    json!({"status":status,"app_id":id,"sha256":review.digest,"installation":"not_checked"})
}

pub(super) async fn check(access: &Access, id: &str, root: &str) -> Result<Value> {
    ensure!(opaque_id(id), "invalid Zoom Marketplace app ID");
    let review = Review::open(&access.preview)?;
    let session = Session::connect(&access.user_access_token_file, &review.plan, root).await?;
    session.matches(id, &review).await.context(
        "Zoom app or exported manifest could not be verified. Inspect Marketplace before taking further action.",
    )?;
    Ok(result("unpublished_manifest_matches", id, &review))
}

pub(super) async fn create(access: &Access, confirm: &str, root: &str) -> Result<Value> {
    let review = Review::open(&access.preview)?;
    ensure!(
        review.digest == confirm,
        "confirmation does not match the Zoom preview"
    );
    ensure!(
        !review.marker.try_exists()?,
        "Zoom creation already attempted in this directory. Run zoom check, not create."
    );
    let session = Session::connect(&access.user_access_token_file, &review.plan, root).await?;
    let url = format!("{root}/marketplace/apps");
    let validation: Validation = response(
        session
            .client
            .post(format!("{url}/manifest/validate"))
            .json(&json!({"manifest":review.request["manifest"]})),
        StatusCode::OK,
    )
    .await
    .context("Zoom could not validate the manifest; no creation attempted")?;
    ensure!(
        validation.ok
            && validation.error.is_none_or(|s| s.is_empty())
            && validation.errors.is_none_or(|e| e.is_empty()),
        "Zoom did not accept the manifest; no creation attempted"
    );
    review.reserve()?;
    // Zoom documents general as an accepted create request, but its response
    // enum omits general. Require independent details and export evidence.
    let created: Created = response(
        session.client.post(url).json(&review.request),
        StatusCode::CREATED,
    )
    .await
    .context(UNCERTAIN)?;
    ensure!(
        created.app_name == review.plan.app.app_name
            && created.app_type.as_deref().is_none_or(|t| t == "general"),
        UNCERTAIN
    );
    session
        .matches(&created.app_id, &review)
        .await
        .context(UNCERTAIN)?;
    Ok(result(
        "created_unpublished_manifest_verified",
        &created.app_id,
        &review,
    ))
}
