//! Bot-scoped Webex registration. The caller journals intent and owns
//! recovery: after any POST only authenticated GETs can establish success.
use reqwest::{
    Client, Response, StatusCode,
    header::{self, HeaderMap, HeaderValue},
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, time::Duration};
use url::Url;
use zeroize::Zeroizing;

const WEBEX: &str = "https://webexapis.com";
const FILTER: &str = "roomType=direct";

pub(super) struct Expected<'a> {
    pub name: &'a str,
    pub target_url: &'a str,
    pub secret: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Failure {
    Invalid,
    Unavailable,
    Conflict,
    Unconfirmed,
}

type Result<T> = std::result::Result<T, Failure>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Registration<'a> {
    name: &'a str,
    target_url: &'a str,
    resource: &'static str,
    event: &'static str,
    filter: &'static str,
    secret: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    items: Vec<Summary>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    id: String,
    name: String,
    target_url: String,
}

#[derive(Deserialize)]
struct Created {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Details<'a> {
    id: String,
    name: String,
    target_url: String,
    resource: String,
    event: String,
    filter: String,
    status: String,
    owned_by: String,
    #[serde(borrow)]
    secret: &'a str,
}

struct Webex<'a> {
    client: Client,
    token: &'a str,
    endpoint: String,
    expected: &'a Expected<'a>,
    target: Url,
}

fn valid_id(id: &str) -> bool {
    (1..=512).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_+=".contains(&c))
}

async fn body(mut response: Response, limit: usize) -> Option<Zeroizing<Vec<u8>>> {
    let mut data = Zeroizing::new(Vec::new());
    while let Some(next) = response.chunk().await.ok()? {
        if data.len() + next.len() > limit {
            return None;
        }
        data.extend_from_slice(&next);
    }
    Some(data)
}

// Cisco's pagination contract uses RFC 5988 Link headers. Accept only
// unambiguous continuations on this exact collection, never an ownership
// filter, a different API path or a URL supplied by a registered app.
fn continuation(headers: &HeaderMap, collection: &str) -> Result<Option<String>> {
    let mut next = None;
    for header in headers.get_all(header::LINK) {
        for link in header
            .to_str()
            .map_err(|_| Failure::Unavailable)?
            .split(',')
        {
            let (target, rel) = link.trim().split_once(';').ok_or(Failure::Unavailable)?;
            let target = target
                .trim()
                .strip_prefix('<')
                .and_then(|v| v.strip_suffix('>'))
                .ok_or(Failure::Unavailable)?;
            match rel.trim() {
                "rel=\"prev\"" | "rel=\"first\"" | "rel=\"last\"" | "rel=prev" | "rel=first"
                | "rel=last" => continue,
                "rel=\"next\"" | "rel=next" if next.is_none() => {}
                _ => return Err(Failure::Unavailable),
            }
            let url = Url::parse(target).map_err(|_| Failure::Unavailable)?;
            if target.len() > 4096
                || !target.starts_with(&format!("{collection}?"))
                || url.as_str() != target
                || url.fragment().is_some()
                || url.query().is_none_or(str::is_empty)
                || !url.query_pairs().all(|(k, _)| {
                    matches!(
                        k.as_ref(),
                        "max" | "after" | "before" | "cursor" | "page" | "offset" | "pageToken"
                    )
                })
            {
                return Err(Failure::Unavailable);
            }
            next = Some(target.to_owned());
        }
    }
    Ok(next)
}

fn same_endpoint(a: &Url, b: &Url) -> bool {
    let path = |url: &Url| {
        percent_encoding::percent_decode_str(url.path().trim_end_matches('/')).collect::<Vec<_>>()
    };
    a.origin() == b.origin() && path(a) == path(b)
}

impl<'a> Webex<'a> {
    fn new(token: &'a str, expected: &'a Expected<'a>, base: &str) -> Result<Self> {
        #[cfg(test)]
        if base != WEBEX
            && !base
                .strip_prefix("http://127.0.0.1:")
                .is_some_and(|port| port.parse::<u16>().is_ok_and(|p| p > 0))
        {
            return Err(Failure::Invalid);
        }
        let target = Url::parse(expected.target_url).map_err(|_| Failure::Invalid)?;
        if !(1..=32_768).contains(&token.len())
            || !token.bytes().all(|c| c.is_ascii_graphic())
            || !(32..=256).contains(&expected.secret.len())
            || !expected.secret.bytes().all(|c| c.is_ascii_graphic())
            || expected.secret == token
            || !(1..=256).contains(&expected.name.len())
            || expected.name.trim() != expected.name
            || expected.name.chars().any(char::is_control)
            || target.scheme() != "https"
            || target.domain().is_none_or(|d| !d.contains('.'))
            || target.as_str() != expected.target_url
            || target.as_str().len() > 2048
            || target.password().is_some()
            || !target.username().is_empty()
            || target.query().is_some()
            || target.fragment().is_some()
        {
            return Err(Failure::Invalid);
        }
        let raw = Zeroizing::new(format!("Bearer {token}"));
        let mut bearer = HeaderValue::from_str(&raw).map_err(|_| Failure::Invalid)?;
        bearer.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, bearer);
        let client = Client::builder()
            .https_only(base == WEBEX)
            .default_headers(headers)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(6))
            .build()
            .map_err(|_| Failure::Unavailable)?;
        Ok(Self {
            client,
            token,
            endpoint: format!("{base}/v1/webhooks"),
            expected,
            target,
        })
    }

    async fn lookup(&self) -> Result<Option<String>> {
        let mut page = self.endpoint.clone();
        let mut seen = HashSet::new();
        let mut matched = None;
        for _ in 0..10 {
            if !seen.insert(page.clone()) {
                return Err(Failure::Unavailable);
            }
            let reply = self
                .client
                .get(&page)
                .send()
                .await
                .map_err(|_| Failure::Unavailable)?;
            if reply.status() != StatusCode::OK {
                return Err(Failure::Unavailable);
            }
            let next = continuation(reply.headers(), &self.endpoint)?;
            let bytes = body(reply, 512 * 1024).await.ok_or(Failure::Unavailable)?;
            let list: Page = serde_json::from_slice(&bytes).map_err(|_| Failure::Unavailable)?;
            if list.items.len() > 100 {
                return Err(Failure::Unavailable);
            }
            for hook in list.items {
                let target = Url::parse(&hook.target_url).map_err(|_| Failure::Unavailable)?;
                if !valid_id(&hook.id) || hook.name.trim().is_empty() {
                    return Err(Failure::Unavailable);
                }
                if hook.name.trim().eq_ignore_ascii_case(self.expected.name)
                    || same_endpoint(&target, &self.target)
                {
                    if matched.is_some()
                        || hook.name != self.expected.name
                        || hook.target_url != self.expected.target_url
                    {
                        return Err(Failure::Conflict);
                    }
                    matched = Some(hook.id);
                }
            }
            let Some(link) = next else { return Ok(matched) };
            page = link;
        }
        Err(Failure::Unavailable)
    }

    async fn find(&self) -> Result<Option<String>> {
        tokio::time::timeout(Duration::from_secs(15), self.lookup())
            .await
            .map_err(|_| Failure::Unavailable)?
    }

    async fn verify(&self, id: String) -> Result<String> {
        if !valid_id(&id) || id == self.expected.secret || id == self.token {
            return Err(Failure::Unconfirmed);
        }
        let reply = self
            .client
            .get(format!("{}/{}", self.endpoint, id))
            .send()
            .await
            .map_err(|_| Failure::Unconfirmed)?;
        if reply.status() != StatusCode::OK {
            return Err(Failure::Unconfirmed);
        }
        let bytes = body(reply, 32 * 1024).await.ok_or(Failure::Unconfirmed)?;
        let record: Details<'_> =
            serde_json::from_slice(&bytes).map_err(|_| Failure::Unconfirmed)?;
        if record.id != id
            || record.name != self.expected.name
            || record.target_url != self.expected.target_url
            || record.event != "created"
            || record.resource != "messages"
            || record.filter != FILTER
            || record.status != "active"
            || record.owned_by != "creator"
            || record.secret != self.expected.secret
        {
            return Err(Failure::Unconfirmed);
        }
        Ok(id)
    }

    async fn create(&self) -> Result<String> {
        if self.find().await?.is_some() {
            return Err(Failure::Conflict);
        }
        let request = Registration {
            name: self.expected.name,
            target_url: self.expected.target_url,
            resource: "messages",
            event: "created",
            filter: FILTER,
            secret: self.expected.secret,
        };
        // From this point forward an effect is possible, even for a lost
        // response or a provider rejection. Never retry or update a webhook.
        let reply = self
            .client
            .post(&self.endpoint)
            .json(&request)
            .send()
            .await
            .map_err(|_| Failure::Unconfirmed)?;
        if reply.status() != StatusCode::OK {
            return Err(Failure::Unconfirmed);
        }
        let bytes = body(reply, 32 * 1024).await.ok_or(Failure::Unconfirmed)?;
        let created: Created = serde_json::from_slice(&bytes).map_err(|_| Failure::Unconfirmed)?;
        self.verify(created.id).await
    }

    async fn recover(&self) -> Result<String> {
        let matching = self
            .find()
            .await
            .map_err(|err| match err {
                Failure::Conflict => Failure::Conflict,
                _ => Failure::Unconfirmed,
            })?
            .ok_or(Failure::Unconfirmed)?;
        self.verify(matching).await
    }
}

pub(super) async fn register(token: &str, expected: &Expected<'_>) -> Result<String> {
    Webex::new(token, expected, WEBEX)?.create().await
}

pub(super) async fn reconcile(token: &str, expected: &Expected<'_>) -> Result<String> {
    Webex::new(token, expected, WEBEX)?.recover().await
}

#[cfg(test)]
pub(super) async fn register_at(
    token: &str,
    expected: &Expected<'_>,
    base: &str,
) -> Result<String> {
    Webex::new(token, expected, base)?.create().await
}

#[cfg(test)]
pub(super) async fn reconcile_at(
    token: &str,
    expected: &Expected<'_>,
    base: &str,
) -> Result<String> {
    Webex::new(token, expected, base)?.recover().await
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;
