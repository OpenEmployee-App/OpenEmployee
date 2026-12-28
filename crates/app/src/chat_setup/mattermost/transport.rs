use super::*;
use reqwest::{
    Client, Request, Response, StatusCode,
    header::{AUTHORIZATION, HeaderValue},
};
use serde::de::DeserializeOwned;
use std::{path::Path, time::Duration};
use zeroize::Zeroizing;

pub(super) fn client() -> reqwest::ClientBuilder {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(20))
}

async fn decode<T: DeserializeOwned>(mut response: Response) -> Result<T> {
    let mut bytes = Zeroizing::new(Vec::new());
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow!("incomplete Mattermost response"))?
    {
        ensure!(
            bytes.len() + chunk.len() <= 65536,
            "Mattermost response too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid Mattermost response"))
}

pub(super) struct Server<'a> {
    client: &'a Client,
    base: &'a str,
    auth: HeaderValue,
}

impl<'a> Server<'a> {
    pub(super) fn new(client: &'a Client, base: &'a str, file: &Path) -> Result<Self> {
        let bytes = journal::read_private(file, 4096)?;
        let token = bytes
            .strip_suffix(b"\r\n")
            .or_else(|| bytes.strip_suffix(b"\n"))
            .unwrap_or(&bytes);
        ensure!(
            !token.is_empty() && token.iter().all(u8::is_ascii_graphic),
            "expected one operator access token"
        );
        let mut value = Zeroizing::new(b"Bearer ".to_vec());
        value.extend_from_slice(token);
        let mut auth =
            HeaderValue::from_bytes(&value).map_err(|_| anyhow!("invalid operator token"))?;
        auth.set_sensitive(true);
        Ok(Self { client, base, auth })
    }

    async fn get(&self, resource: &str) -> Result<Response> {
        self.client
            .get(format!("{}/api/v4/{resource}", self.base))
            .header(AUTHORIZATION, self.auth.clone())
            .send()
            .await
            .map_err(|_| anyhow!("Mattermost read failed"))
    }

    pub(super) async fn verify_operator(&self, expected: &str) -> Result<()> {
        let response = self.get("users/me").await?;
        ensure!(
            response.status() == StatusCode::OK,
            "cannot verify the Mattermost operator"
        );
        let user: User = decode(response).await?;
        ensure!(
            user.id == expected
                && user.delete_at == 0
                && !user.is_bot
                && user
                    .roles
                    .split_ascii_whitespace()
                    .any(|role| role == "system_user")
                && !user
                    .roles
                    .split_ascii_whitespace()
                    .any(|role| role == "system_guest"),
            "expected the specified active human Mattermost operator"
        );
        Ok(())
    }

    pub(super) async fn find(&self, username: &str) -> Result<Option<User>> {
        let response = self.get(&format!("users/username/{username}")).await?;
        if response.status() == StatusCode::NOT_FOUND {
            // A generic 404 from a proxy or a different endpoint is not
            // evidence that a username is vacant.
            let error: Value = decode(response).await?;
            ensure!(
                error["id"] == "app.user.get_by_username.app_error" && error["status_code"] == 404,
                "unrecognized Mattermost username lookup response"
            );
            return Ok(None);
        }
        ensure!(
            response.status() == StatusCode::OK,
            "username lookup denied or unavailable"
        );
        Ok(Some(decode(response).await?))
    }

    pub(super) async fn verify_bot(&self, args: &CreateBot, user: &User) -> Result<()> {
        ensure!(
            valid_id(&user.id)
                && user.username == args.username
                && user.delete_at == 0
                && user.is_bot
                && user.roles == "system_user",
            "expected an active, unprivileged bot account"
        );
        let response = self
            .get(&format!("bots/{}?include_deleted=true", user.id))
            .await?;
        ensure!(
            response.status() == StatusCode::OK,
            "cannot read the Mattermost bot"
        );
        let bot: Bot = decode(response).await?;
        ensure!(
            bot.user_id == user.id && bot.matches(args),
            "the Mattermost bot differs from the reviewed request"
        );
        Ok(())
    }

    pub(super) fn prepare(&self, body: &Value) -> Result<Request> {
        self.client
            .post(format!("{}/api/v4/bots", self.base))
            .header(AUTHORIZATION, self.auth.clone())
            .json(body)
            .build()
            .map_err(|_| anyhow!("cannot prepare Mattermost bot creation"))
    }

    pub(super) async fn create_once(&self, request: Request) -> Option<Bot> {
        let response = self.client.execute(request).await.ok()?;
        if response.status() != StatusCode::CREATED {
            return None;
        }
        decode(response).await.ok()
    }
}
