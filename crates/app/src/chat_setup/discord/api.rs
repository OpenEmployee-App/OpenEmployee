use anyhow::{Result, anyhow, ensure};
use reqwest::{
    Client, StatusCode,
    header::{AUTHORIZATION, HeaderValue},
};
use serde::de::DeserializeOwned;
use std::{fs, os::unix::fs::MetadataExt, path::Path, time::Duration};
use zeroize::Zeroizing;

const ROOT: &str = "https://discord.com/api/v10";
const LIMIT: usize = 512 * 1024;

pub(super) struct Api {
    root: String,
    client: Client,
    auth: HeaderValue,
}

fn authorization(file: &Path) -> Result<HeaderValue> {
    let meta = fs::symlink_metadata(file)?;
    ensure!(
        meta.is_file() && meta.nlink() == 1 && matches!(meta.mode() & 0o7777, 0o400 | 0o600),
        "use one private regular Discord bot token file (0400 or 0600)"
    );
    let token = super::super::private_file(file)?;
    ensure!(
        token.bytes().all(|b| b.is_ascii_graphic()),
        "expected a single Discord bot token"
    );
    let raw = Zeroizing::new(format!("Bot {}", token.as_str()));
    let mut value = HeaderValue::from_bytes(raw.as_bytes())
        .map_err(|_| anyhow!("invalid Discord bot token"))?;
    value.set_sensitive(true);
    Ok(value)
}

impl Api {
    pub(super) fn new(
        file: &Path,
        #[cfg(test)] fixture: Option<std::net::SocketAddr>,
    ) -> Result<Self> {
        let root = ROOT.to_owned();
        #[cfg(test)]
        let root = if let Some(addr) = fixture {
            ensure!(addr.ip().is_loopback(), "expected a loopback fixture");
            format!("http://{addr}/api/v10")
        } else {
            root
        };
        let auth = authorization(file)?;
        let client = Client::builder()
            .user_agent(concat!(
                "DiscordBot (https://openemployee.app, ",
                env!("CARGO_PKG_VERSION"),
                ")"
            ))
            .https_only(root == ROOT)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| anyhow!("Discord client unavailable"))?;
        Ok(Self { root, client, auth })
    }

    pub(super) async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let mut response = self
            .client
            .get(format!("{}{path}", self.root))
            .header(AUTHORIZATION, self.auth.clone())
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|_| anyhow!("Discord read failed"))?;
        ensure!(
            response.status() != StatusCode::TOO_MANY_REQUESTS,
            "Discord rate limited the read; retry later without repeating the installation"
        );
        ensure!(
            response.status() == StatusCode::OK
                && response
                    .headers()
                    .get("content-type")
                    .and_then(|h| h.to_str().ok())
                    .and_then(|h| h.split(';').next())
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json")),
            "Discord read did not return the requested JSON; check the token, app and guild"
        );
        let mut bytes = Zeroizing::new(Vec::new());
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| anyhow!("incomplete Discord response"))?
        {
            ensure!(
                chunk.len() <= LIMIT - bytes.len(),
                "Discord response too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes)
            .map_err(|_| anyhow!("incomplete Discord verification details"))
    }
}
