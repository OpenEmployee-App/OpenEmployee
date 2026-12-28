//! Tenant catalog submission is a separate, explicitly approved operator action.
use super::*;
use anyhow::{anyhow, bail};
use reqwest::{
    Client, Response, StatusCode,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue, RETRY_AFTER},
};
use serde::Deserialize;
use std::{
    fs::{self, File},
    io::{Cursor, Read},
    os::unix::fs::MetadataExt,
    path::Path,
    time::Duration,
};
use zip::ZipArchive;

pub(super) const GRAPH: &str = "https://graph.microsoft.com/v1.0";
const UNCERTAIN: &str = "Teams upload outcome unconfirmed. Check the tenant catalog and pending submissions before considering another attempt.";

#[derive(clap::Args)]
pub(super) struct Publish {
    /// Exact ZIP created and reviewed with this version of the package command.
    #[arg(long)]
    package: PathBuf,
    /// Full lowercase SHA-256 of the reviewed ZIP.
    #[arg(long)]
    approve_sha256: String,
    /// Expected Microsoft Entra tenant, verified against Graph before upload.
    #[arg(long)]
    tenant_id: Uuid,
    /// Private regular file containing a delegated Graph access token.
    #[arg(long)]
    token_file: PathBuf,
    /// Ask Graph to publish immediately as an administrator instead of requesting review.
    #[arg(long)]
    publish_now: bool,
}

pub(super) fn read_file(path: &Path, limit: u64, private: bool) -> Result<Vec<u8>> {
    let before = fs::symlink_metadata(path)?;
    ensure!(before.is_file(), "expected a regular file, not a link");
    let file = File::open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && (before.dev(), before.ino()) == (meta.dev(), meta.ino()),
        "input file changed"
    );
    ensure!(
        !private || meta.mode() & 0o077 == 0,
        "token file must be private (mode 0600 or 0400)"
    );
    ensure!(meta.len() <= limit, "input file too large");
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        !bytes.is_empty() && bytes.len() as u64 <= limit,
        "invalid input file length"
    );
    Ok(bytes)
}

pub(super) fn authorization(path: &Path) -> Result<HeaderValue> {
    let bytes = read_file(path, 32 * 1024, true)?;
    let token = bytes
        .strip_suffix(b"\r\n")
        .or_else(|| bytes.strip_suffix(b"\n"))
        .unwrap_or(&bytes);
    ensure!(
        !token.is_empty() && token.iter().all(u8::is_ascii_graphic),
        "expected one Graph access token"
    );
    let mut value = HeaderValue::from_bytes(&[b"Bearer ".as_slice(), token].concat())?;
    value.set_sensitive(true);
    Ok(value)
}

// Accept only our exact personal bot package, never a repacked archive with
// extra permissions, another command, a different icon or extra files.
fn inspect(bytes: &[u8]) -> Result<package::App> {
    #[derive(Deserialize)]
    struct Manifest {
        id: Uuid,
        version: String,
        developer: package::Developer,
        bots: [Bot; 1],
    }
    #[derive(Deserialize)]
    struct Bot {
        #[serde(rename = "botId")]
        bot_id: Uuid,
    }
    let mut zip = ZipArchive::new(Cursor::new(bytes))?;
    ensure!(zip.len() == 3, "wrong package structure");
    let mut text = Vec::new();
    zip.by_name("manifest.json")?
        .take(32 * 1024)
        .read_to_end(&mut text)?;
    let manifest: Manifest = serde_json::from_slice(&text)?;
    let app = package::App {
        id: manifest.id,
        version: manifest.version,
        developer: manifest.developer,
        bot_id: manifest.bots[0].bot_id,
    };
    ensure!(app.zip()? == bytes, "not a generated package");
    Ok(app)
}

pub(super) async fn response_json(mut response: Response) -> Result<Value> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(bytes.len() + chunk.len() <= 65536, "response too large");
        bytes.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&bytes)?)
}

pub(super) async fn collection(request: reqwest::RequestBuilder) -> Result<Vec<Value>> {
    read_collection(request.send().await?, false).await
}

pub(super) async fn advanced(request: reqwest::RequestBuilder) -> Result<Vec<Value>> {
    read_collection(
        request
            .header("ConsistencyLevel", "eventual")
            .query(&[("$count", "true")])
            .send()
            .await?,
        true,
    )
    .await
}

async fn preflight(
    request: reqwest::RequestBuilder,
    lookup: &str,
    stopped: &str,
) -> Result<Vec<Value>> {
    let failed = || anyhow!("could not confirm the {lookup}; {stopped}");
    let response = request.send().await.map_err(|_| failed())?;
    match response.status() {
        StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => bail!(
            "Graph refused the {lookup} lookup (HTTP {}); {stopped}. Check the account and its Graph permissions.",
            response.status().as_u16()
        ),
        StatusCode::TOO_MANY_REQUESTS => {
            // Do not echo arbitrary response text or choose between conflicting delays.
            let mut hints = response.headers().get_all(RETRY_AFTER).iter();
            let seconds = hints
                .next()
                .filter(|_| hints.next().is_none())
                .and_then(|v| v.to_str().ok())
                .filter(|v| v.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|v| v.parse::<u32>().ok())
                .filter(|s| *s > 0);
            let wait = seconds.map_or_else(
                || "Wait before repeating the check.".to_string(),
                |s| format!("Wait at least {s} seconds before repeating the check."),
            );
            bail!("Graph rate limited the {lookup} lookup (HTTP 429); {stopped}. {wait}");
        }
        _ => {}
    }
    read_collection(response, false).await.map_err(|_| failed())
}

async fn read_collection(response: Response, require_count: bool) -> Result<Vec<Value>> {
    ensure!(response.status() == StatusCode::OK, "Graph read failed");
    let mut result = response_json(response).await?;
    ensure!(result.get("error").is_none(), "Graph returned an error");
    ensure!(result.get("@odata.nextLink").is_none(), "incomplete result");
    match result.get_mut("value").map(Value::take) {
        Some(Value::Array(items))
            if result.get("@odata.count").map_or(!require_count, |count| {
                count.as_u64() == Some(items.len() as u64)
            }) =>
        {
            Ok(items)
        }
        _ => bail!("malformed Graph collection"),
    }
}

pub(super) fn id(value: &Value) -> Option<Uuid> {
    value.as_str()?.parse().ok()
}

pub(super) fn client() -> reqwest::ClientBuilder {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(20))
}

pub(super) async fn run(args: Publish) -> Result<Value> {
    submit(args, &client().https_only(true).build()?, GRAPH).await
}

pub(super) fn reviewed_package(path: &Path, approved: &str) -> Result<(Vec<u8>, package::App)> {
    let bytes = read_file(path, 256 * 1024, false)?;
    ensure!(
        digest(&bytes) == approved,
        "review and approve the exact ZIP SHA-256"
    );
    let app = inspect(&bytes)
        .map_err(|_| anyhow!("use the unchanged personal Teams ZIP generated by this version"))?;
    Ok((bytes, app))
}

pub(super) async fn verify_tenant(
    client: &Client,
    graph: &str,
    auth: &HeaderValue,
    tenant: Uuid,
) -> Result<()> {
    let organizations = preflight(
        client
            .get(format!("{graph}/organization"))
            .query(&[("$select", "id")])
            .header(AUTHORIZATION, auth.clone()),
        "organization",
        "no change attempted on this run",
    )
    .await?;
    ensure!(
        organizations.len() == 1 && id(&organizations[0]["id"]) == Some(tenant),
        "unexpected Graph organization; no change attempted"
    );
    Ok(())
}

pub(super) fn reserve(marker: &Path, intent: &Value) -> Result<()> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(marker)
        .context("cannot reserve this Teams operation; check for a prior attempt")?;
    serde_json::to_writer_pretty(&mut file, intent)?;
    file.sync_all()?;
    let parent = marker
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    File::open(parent)?.sync_all()?;
    Ok(())
}

async fn submit(args: Publish, client: &Client, graph: &str) -> Result<Value> {
    ensure!(!args.tenant_id.is_nil(), "expected a nonzero tenant ID");
    let (bytes, app) = reviewed_package(&args.package, &args.approve_sha256)?;
    let marker = args
        .package
        .with_file_name(format!("teams-{}-{}.attempt.json", args.tenant_id, app.id));
    ensure!(
        !marker.try_exists()?,
        "prior Teams submission recorded; reconcile with the tenant catalog and admin review queue"
    );
    let auth = authorization(&args.token_file)?;
    verify_tenant(client, graph, &auth, args.tenant_id).await?;
    let catalog = format!("{graph}/appCatalogs/teamsApps");
    let existing = preflight(
        client
            .get(&catalog)
            .query(&[("$filter", format!("externalId eq '{}'", app.id))])
            .header(AUTHORIZATION, auth.clone()),
        "Teams catalog",
        "no upload attempted on this run",
    )
    .await?;
    ensure!(
        existing.is_empty(),
        "this app already exists; check its catalog entry and pending reviews"
    );
    let request = client
        .post(catalog)
        .query(&[("requiresReview", !args.publish_now)])
        .header(AUTHORIZATION, auth)
        .header(CONTENT_TYPE, "application/zip")
        .body(bytes)
        .build()
        .map_err(|_| anyhow!("could not prepare the Teams submission"))?;

    // Create and sync the intent before sending. A lost reply or process
    // restart must not cause a second request for this tenant/app pair.
    let mut intent = json!({
        "tenant_id":args.tenant_id,"app_id":app.id,"bot_id":app.bot_id,"version":app.version,
        "sha256":args.approve_sha256, "requires_review":!args.publish_now
    });
    reserve(&marker, &intent)?;

    let response = client
        .execute(request)
        .await
        .map_err(|_| anyhow!(UNCERTAIN))?;
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        bail!("Graph rate limited the upload (HTTP 429). Keep the attempt file. {UNCERTAIN}");
    }
    ensure!(
        matches!(status, StatusCode::OK | StatusCode::CREATED),
        "Graph returned HTTP {}. {UNCERTAIN}",
        status.as_u16()
    );
    let result = response_json(response)
        .await
        .map_err(|_| anyhow!(UNCERTAIN))?;
    ensure!(result.get("error").is_none(), "{UNCERTAIN}");
    let catalog_id = id(&result["id"])
        .filter(|id| !id.is_nil())
        .ok_or_else(|| anyhow!(UNCERTAIN))?;
    ensure!(
        id(&result["externalId"]) == Some(app.id) && result["distributionMethod"] == "organization",
        "{UNCERTAIN}"
    );
    intent["catalog_id"] = json!(catalog_id);
    intent["next"] = json!(if args.publish_now {
        "Check availability in Teams admin center. Installation and access grants are separate."
    } else {
        "Check the admin review queue. Approval, installation and access grants are separate."
    });
    Ok(intent)
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;
