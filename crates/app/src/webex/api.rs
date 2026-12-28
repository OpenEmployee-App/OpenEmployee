use super::Error;
use reqwest::{Client, StatusCode, header, redirect, retry};
use serde::de::DeserializeOwned;
use std::time::Duration;

const BASE: &str = "https://webexapis.com";
const MAX_REPLY: usize = 128 * 1024;

pub(super) struct Api<'a> {
    client: Client,
    token: &'a str,
    base: &'a str,
}

impl<'a> Api<'a> {
    pub(super) fn new(token: &'a str) -> Result<Self, Error> {
        Self::build(token, BASE)
    }

    #[cfg(test)]
    pub(super) fn fixture(token: &'a str, base: &'a str) -> Result<Self, Error> {
        let origin = base.strip_suffix("/v1").unwrap_or(base);
        let address = origin
            .strip_prefix("http://")
            .and_then(|a| a.parse::<std::net::SocketAddr>().ok())
            .filter(|a| a.ip().is_loopback() && a.port() != 0)
            .ok_or(Error::Invalid)?;
        if origin != format!("http://{address}") {
            return Err(Error::Invalid);
        }
        Self::build(token, origin)
    }

    fn build(token: &'a str, base: &'a str) -> Result<Self, Error> {
        if !(1..=8192).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::Invalid);
        }
        let client = Client::builder()
            .https_only(base == BASE)
            .no_proxy()
            .redirect(redirect::Policy::none())
            .retry(retry::never())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(4))
            .build()
            .map_err(|_| Error::Unavailable)?;
        Ok(Self {
            client,
            token,
            base,
        })
    }

    pub(super) async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, Error> {
        let mut response = self
            .client
            .get(format!("{}/v1{path}", self.base))
            .bearer_auth(self.token)
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|_| Error::Unavailable)?;
        match response.status() {
            StatusCode::OK => (),
            StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN
            | StatusCode::NOT_FOUND
            | StatusCode::GONE => return Err(Error::Denied),
            _ => return Err(Error::Unavailable),
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_REPLY as u64)
            || !response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| {
                    v.split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case("application/json")
                })
        {
            return Err(Error::Unavailable);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Unavailable)? {
            if chunk.len() > MAX_REPLY - bytes.len() {
                return Err(Error::Unavailable);
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| Error::Denied)
    }
}
