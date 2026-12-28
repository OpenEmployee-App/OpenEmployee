//! Stage a new, disabled Workspace add-on against an operator-provided endpoint.
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, StatusCode, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
#[path = "google/tests.rs"]
mod tests;

const ROOT: &str = "https://gsuiteaddons.googleapis.com/v1";
const MASK: &str = "displayName,description,state,interactiveFeatureConfig";

#[derive(clap::Args)]
#[command(group(clap::ArgGroup::new("google_online").args(["check", "apply_sha256"])))]
pub(crate) struct Args {
    /// Numeric Google Cloud project number, not the project ID.
    #[arg(long)]
    project_number: String,
    /// Public Chat app name (3-25 characters).
    #[arg(long)]
    display_name: String,
    /// Public description (1-40 characters).
    #[arg(long)]
    description: String,
    /// The OpenEmployee Google Chat callback or another Workspace add-on's HTTPS common URL.
    #[arg(long)]
    addon_endpoint: String,
    /// Read current status only. Without this or --apply-sha256, preview offline.
    #[arg(long, requires = "user_access_token_file")]
    check: bool,
    /// Stage the exact preview in an empty project configuration, disabled.
    #[arg(long, requires = "user_access_token_file")]
    apply_sha256: Option<String>,
    /// Private file containing one human Google OAuth access token (cloud-platform).
    #[arg(long, requires = "google_online")]
    user_access_token_file: Option<PathBuf>,
}

struct Plan {
    read_url: String,
    patch_url: String,
    config: Value,
    sha256: String,
}

fn endpoint(raw: &str) -> Result<String> {
    let url = Url::parse(raw).map_err(|_| anyhow::anyhow!("invalid add-on endpoint"))?;
    if let Some(suffix) = url.path().strip_prefix("/api/v1/ingress/google-chat/") {
        let id = uuid::Uuid::parse_str(suffix).context("invalid Google Chat connection")?;
        let canonical =
            openemployee_store::google_chat::endpoint(&url.origin().ascii_serialization(), id)?;
        ensure!(
            canonical == raw,
            "use the exact Google Chat callback from Administration"
        );
        return Ok(canonical);
    }
    ensure!(
        url.scheme() == "https"
            && url.domain().is_some_and(|s| {
                s.contains('.')
                    && !s.ends_with(".localhost")
                    && s.len() <= 253
                    && s.split('.').all(|label| {
                        !label.is_empty()
                            && label.len() <= 63
                            && !label.starts_with('-')
                            && !label.ends_with('-')
                            && label
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                    })
            })
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url
                .path()
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"/-._~".contains(&c))
            && !url.path().to_ascii_lowercase().contains("/api/v1/ingress/")
            && (raw == url.as_str() || format!("{raw}/") == url.as_str()),
        "supply the canonical HTTPS URL of your own Workspace add-on, without credentials, query or fragment"
    );
    Ok(url.into())
}

impl Plan {
    fn new(args: &Args, root: &str) -> Result<Self> {
        let number = &args.project_number;
        ensure!(
            number
                .parse::<u64>()
                .is_ok_and(|n| n != 0 && n.to_string() == *number),
            "use a numeric Google Cloud project number"
        );
        for (label, value, min, max) in [
            ("display name", &args.display_name, 3, 25),
            ("description", &args.description, 1, 40),
        ] {
            ensure!(
                (min..=max).contains(&value.chars().count())
                    && value.trim() == value
                    && !value.chars().any(char::is_control),
                "{label} must be {min}-{max} printable characters without outer whitespace"
            );
        }
        let name = format!("projects/{number}/chatAppConfig");
        let patch_url = format!("{root}/{name}?updateMask={MASK}");
        let mut config = json!({
            "name": name,
            "displayName": args.display_name,
            "description": args.description,
            "state": "DISABLED",
            "interactiveFeatureConfig": {
                "connectionConfig": {
                    "httpEndpointConfig": { "commonUrl": endpoint(&args.addon_endpoint)? }
                }
            }
        });
        // Keep the bytes independent of serde_json's preserve_order feature.
        config.sort_all_objects();
        let sha256 = hex::encode(
            Sha256::new()
                .chain_update(format!("PATCH {patch_url}\n"))
                .chain_update(serde_json::to_vec(&config)?)
                .finalize(),
        );
        Ok(Self {
            read_url: format!("{root}/{name}?view=FULL"),
            patch_url,
            config,
            sha256,
        })
    }

    fn preview(&self) -> Value {
        json!({
            "status": "offline_preview",
            "precondition": "empty_chat_app_config",
            "method": "PATCH",
            "url": self.patch_url,
            "body": self.config,
            "apply_sha256": self.sha256,
        })
    }

    fn classify(&self, actual: &Value) -> Result<State> {
        let fields = actual.as_object().context("invalid Google configuration")?;
        // An unsaved singleton can be empty or carry only the resource name.
        if fields.is_empty() {
            return Ok(State::Empty);
        }
        ensure!(
            actual["name"] == self.config["name"],
            "unexpected Google resource"
        );
        if fields.len() == 1 {
            return Ok(State::Empty);
        }
        let Some(interactive) = actual["interactiveFeatureConfig"].as_object() else {
            return Ok(State::Other);
        };
        let expected = &self.config["interactiveFeatureConfig"];
        // Google can include explicit defaults. Reject unknown interactive
        // settings instead of treating a broader integration as our draft.
        let scoped = interactive.iter().all(|(key, value)| match key.as_str() {
            "connectionConfig" => value == &expected[key],
            "supportsMultiuserSpaces" => value == false,
            "appCommands" | "urlPatterns" | "allowlistedTestingPrincipals" => {
                value.as_array().is_some_and(Vec::is_empty)
            }
            "agenticConfig" => value == &json!({}) || value == &json!({"isAgentic":false}),
            _ => false,
        });
        let staged = scoped
            && interactive.contains_key("connectionConfig")
            && actual["displayName"] == self.config["displayName"]
            && actual["description"] == self.config["description"]
            && actual["state"] == "DISABLED";
        Ok(if staged { State::Staged } else { State::Other })
    }
}

#[derive(Debug, PartialEq, Eq)]
enum State {
    Empty,
    Staged,
    Other,
}

fn authorization(path: &Path) -> Result<header::HeaderValue> {
    const MAX: u64 = 16 * 1024;
    let before = path.symlink_metadata()?;
    ensure!(
        before.is_file(),
        "expected a private regular access-token file"
    );
    let file = File::open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && before.dev() == meta.dev()
            && before.ino() == meta.ino()
            && matches!(meta.mode() & 0o7777, 0o600 | 0o400)
            && meta.nlink() == 1
            && meta.len() <= MAX,
        "expected a private, unshared access-token file (mode 0600 or 0400)"
    );
    let mut raw = String::new();
    file.take(MAX + 1)
        .read_to_string(&mut raw)
        .map_err(|_| anyhow::anyhow!("cannot read access-token file"))?;
    let token = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(&raw);
    ensure!(
        !token.is_empty()
            && raw.len() <= MAX as usize
            && token
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-._~+/=".contains(&c)),
        "expected one raw human OAuth access token"
    );
    let mut auth = header::HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| anyhow::anyhow!("invalid access-token file"))?;
    auth.set_sensitive(true);
    Ok(auth)
}

async fn read(client: &Client, plan: &Plan) -> Result<State> {
    let mut reply = client
        .get(&plan.read_url)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Google configuration read failed"))?;
    ensure!(
        reply.status() == StatusCode::OK,
        "Google configuration read returned HTTP {}",
        reply.status().as_u16()
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = reply
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("incomplete Google response"))?
    {
        ensure!(
            bytes.len() + chunk.len() <= 256 * 1024,
            "Google response exceeds limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    let value =
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid Google response"))?;
    plan.classify(&value)
}

async fn execute(args: Args, root: &str) -> Result<Value> {
    let plan = Plan::new(&args, root)?;
    if !args.check && args.apply_sha256.is_none() {
        return Ok(plan.preview());
    }
    if !args.check {
        ensure!(
            args.apply_sha256.as_ref() == Some(&plan.sha256),
            "confirmation differs from the preview; no request sent"
        );
    }
    let file = args
        .user_access_token_file
        .as_ref()
        .context("missing access-token file")?;
    let mut headers = header::HeaderMap::new();
    headers.insert(header::AUTHORIZATION, authorization(file)?);
    let client = Client::builder()
        .https_only(!cfg!(test))
        .default_headers(headers)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|_| anyhow::anyhow!("cannot build Google client"))?;
    let current = read(&client, &plan).await?;
    let status = match current {
        State::Staged => "already_staged",
        State::Other if args.check => "different_configuration",
        State::Other => bail!("Google Chat is already configured; no PATCH sent"),
        State::Empty if args.check => "empty",
        State::Empty => {
            // Google's singleton has no documented ETag. Never retry a PATCH,
            // including after a dropped response. A separate read is the proof.
            let reply = client
                .patch(&plan.patch_url)
                .json(&plan.config)
                .send()
                .await;
            let code = reply.ok().map(|r| r.status());
            if !matches!(read(&client, &plan).await, Ok(State::Staged)) {
                let status = code
                    .map(|s| s.as_u16().to_string())
                    .unwrap_or_else(|| "unknown".into());
                bail!(
                    "Google PATCH status {status}; result unconfirmed. Use --check and reconcile before another write"
                );
            }
            if code == Some(StatusCode::OK) {
                "staged_verified"
            } else {
                "staged_observed_after_unconfirmed_patch"
            }
        }
    };
    Ok(json!({"status":status, "resource":plan.config["name"], "plan_sha256":plan.sha256}))
}

pub(crate) async fn run(args: Args) -> Result<()> {
    println!(
        "{}",
        serde_json::to_string_pretty(&execute(args, ROOT).await?)?
    );
    Ok(())
}
