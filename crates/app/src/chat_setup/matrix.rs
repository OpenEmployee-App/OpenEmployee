//! Offline Matrix application service registration for a single local sender.
//! An Element client cannot configure a homeserver or supply an AS receiver.
use anyhow::{Result, ensure};
use openemployee_store::matrix::{dns, identifier, server};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use url::Url;

pub(super) mod intake;
mod output;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

const REGISTRATION: &str = "registration.yaml";
const RECEIVER: &str = "receiver-hs-token";
const RECEIPT: &str = "receipt.json";

#[derive(clap::Args)]
pub(super) struct Args {
    #[command(subcommand)]
    operation: Operation,
}

#[derive(clap::Subcommand)]
enum Operation {
    /// Review one local sender, HTTPS service and private files without generating secrets.
    Preview(Plan),
    /// Make a single new private registration. Never overwrite existing files.
    Generate {
        /// Unmodified output of the preview command.
        #[arg(long)]
        preview: PathBuf,
        /// SHA-256 of the reviewed sender, service and output paths.
        #[arg(long)]
        confirm: String,
    },
    /// Verify local registration, receiver secret, receipt and file permissions.
    Check {
        #[arg(long)]
        preview: PathBuf,
    },
}

#[derive(clap::Args, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    /// Matrix server name from the user ID, not the client API URL.
    #[arg(long)]
    server_name: String,
    /// Permanent application service ID, unique on this server.
    #[arg(long)]
    service_id: String,
    /// New reserved localpart beginning with an underscore, e.g. _oe_queue.
    #[arg(long)]
    sender_localpart: String,
    /// HTTPS base URL of your own Matrix application service.
    #[arg(long)]
    service_url: String,
    /// New absolute directory below a private directory owned by you (0700).
    #[arg(long)]
    output_dir: PathBuf,
}

fn endpoint(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    raw.len() <= 2048
        && url.scheme() == "https"
        && url.domain().is_some_and(dns)
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.port() != Some(0)
        && (url.as_str() == raw || url.origin().ascii_serialization() == raw)
        && !url.path().contains("//")
        && !raw.ends_with('/')
        && url
            .path()
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-._~".contains(&b))
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

impl Plan {
    fn mxid(&self) -> String {
        format!("@{}:{}", self.sender_localpart, self.server_name)
    }

    fn registration(&self) -> Value {
        // Matrix AS API: sender_localpart is already covered. The users
        // namespace would authorize additional identities.
        json!({
            "id":self.service_id,"url":self.service_url,"sender_localpart":self.sender_localpart,
            "namespaces":{"users":[],"aliases":[],"rooms":[]},
            "protocols":[],"rate_limited":true,"receive_ephemeral":false,
        })
    }

    fn review(&self) -> Result<Value> {
        ensure!(
            server(&self.server_name) && self.mxid().len() <= 255,
            "use an exact lower-case Matrix DNS server name, optional port, and a user ID of at most 255 bytes"
        );
        ensure!(
            identifier(&self.service_id)
                && self
                    .sender_localpart
                    .strip_prefix('_')
                    .is_some_and(identifier),
            "use a dedicated _bot localpart and permanent service ID with lower-case letters, digits, underscores or hyphens"
        );
        ensure!(
            endpoint(&self.service_url),
            "use an exact HTTPS service base URL without credentials, query, fragment, encoded path or trailing slash"
        );
        let dir = &self.output_dir;
        ensure!(
            dir.is_absolute()
                && dir.file_name().is_some()
                && dir.to_str().is_some_and(|s| s.len() <= 3072
                    && !s.chars().any(char::is_control)
                    && s[1..]
                        .split('/')
                        .all(|p| !p.is_empty() && !matches!(p, "." | ".."))),
            "use an absolute output path without aliases, dot components or trailing slash"
        );
        let review = json!({
            "version":1,"plan":self,"sender":self.mxid(),"registration":self.registration(),
            "files":{"homeserver":dir.join(REGISTRATION),"receiver":dir.join(RECEIVER),"receipt":dir.join(RECEIPT)},
            "authority":"One dedicated local sender. No additional user, alias, or room namespaces. A homeserver may forward events targeting that sender or in rooms it joins.",
            "handoff":"Only the homeserver file contains both directional tokens. The receiver file holds its inbound verification token only. The receipt contains checksums.",
            "activation":"Manual homeserver administrator action. No OpenEmployee receiver, joining, content retrieval or decryption.",
        });
        Ok(json!({"sha256":digest(&serde_json::to_vec(&review)?),"review":review}))
    }
}

pub(super) async fn run(args: Args) -> Result<()> {
    let output = match args.operation {
        Operation::Preview(plan) => plan.review()?,
        Operation::Generate { preview, confirm } => output::execute(&preview, Some(&confirm))?,
        Operation::Check { preview } => output::execute(&preview, None)?,
    };
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}
