//! LINE WORKS signs the event body, not the bot header. Pin the secret to
//! the reviewed connection and recheck the actual bot and account before use.
use axum::http::{HeaderMap, StatusCode, header};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, SecondsFormat, Utc};
use openemployee_store::line_works::user_id;
use reqwest::{Client, RequestBuilder};
use ring::hmac;
use serde::{Deserialize, de::DeserializeOwned};
use std::{collections::HashSet, time::Duration};
use zeroize::Zeroizing;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

const ORIGIN: &str = "https://www.worksapis.com";
const MAX_REPLY: usize = 128 * 1024;

pub(super) struct Message {
    pub actor: String,
    pub issued_ms: i64,
    pub text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    source: Source,
    issued_time: String,
    content: Text,
}

// A one-to-one message omits channelId entirely. Reject even a null channelId,
// and reject postbacks or new shapes until their meaning has been reviewed.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Source {
    user_id: String,
    domain_id: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Text {
    #[serde(rename = "type")]
    kind: String,
    text: String,
}

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

fn json(headers: &HeaderMap) -> bool {
    let Some(value) = single(headers, "content-type") else {
        return false;
    };
    let mut parts = value.split(';').map(str::trim);
    parts
        .next()
        .is_some_and(|v| v.eq_ignore_ascii_case("application/json"))
        && parts
            .next()
            .is_none_or(|v| v.eq_ignore_ascii_case("charset=utf-8"))
        && parts.next().is_none()
}

fn valid_ids(bot: u64, domain: u64) -> bool {
    (1..=i64::MAX as u64).contains(&bot) && (1..=i32::MAX as u64).contains(&domain)
}

pub(super) fn authenticate(
    headers: &HeaderMap,
    body: &[u8],
    secret: &str,
    bot: u64,
    domain: u64,
    now: DateTime<Utc>,
) -> Option<Message> {
    if !valid_ids(bot, domain)
        || body.len() > 16 * 1024
        || !(1..=1024).contains(&secret.len())
        || !secret.bytes().all(|b| b.is_ascii_graphic())
        || !json(headers)
        || single(headers, "x-works-botid")? != bot.to_string()
    {
        return None;
    }
    let signature = single(headers, "x-works-signature")?;
    if signature.len() != 44 {
        return None;
    }
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    hmac::verify(&key, body, &STANDARD.decode(signature).ok()?).ok()?;
    let event: Event = serde_json::from_slice(body).ok()?;
    let issued = DateTime::parse_from_rfc3339(&event.issued_time).ok()?;
    let issued_ms = issued.timestamp_millis();
    let text = event.content.text;
    if event.kind != "message"
        || event.content.kind != "text"
        || event.source.domain_id != domain
        || !user_id(&event.source.user_id)
        || issued.offset().local_minus_utc() != 0
        || issued.timestamp_subsec_millis() >= 1000
        || issued.to_rfc3339_opts(SecondsFormat::Millis, true) != event.issued_time
        || now.timestamp_millis().abs_diff(issued_ms) > 300_000
        || text.trim().is_empty()
        || text.chars().count() > 220
        || text.chars().any(char::is_control)
    {
        return None;
    }
    Some(Message {
        actor: event.source.user_id,
        issued_ms,
        text,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bot {
    bot_id: u64,
    allow_domains: Vec<u64>,
    enable_callback: bool,
    enable_group_join: bool,
    channel_events: Vec<String>,
    callback_events: Vec<String>,
    callback_url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Domain {
    domain_id: u64,
    allow_to_selected_member: bool,
    #[serde(rename = "visible")]
    _visible: bool,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Metadata {
    #[serde(default, deserialize_with = "cursor")]
    next_cursor: Option<String>,
}

// The final page omits nextCursor. An explicit null is not a terminal marker.
fn cursor<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    String::deserialize(input).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Domains {
    domains: Vec<Domain>,
    #[serde(default)]
    response_meta_data: Metadata,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Members {
    members: Vec<String>,
    #[serde(default)]
    response_meta_data: Metadata,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Organization {
    domain_id: u64,
    primary: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Leave {
    is_leave_of_absence: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct User {
    user_id: String,
    domain_id: u64,
    is_pending: bool,
    is_awaiting: bool,
    is_suspended: bool,
    is_deleted: bool,
    leave_of_absence: Leave,
    organizations: Vec<Organization>,
    // The documented directory profile has no universal human/guest flag.
    // Reject contrary signals; an independent employee link is still required.
    #[serde(default)]
    is_guest: bool,
    #[serde(default)]
    is_bot: bool,
    #[serde(default)]
    is_external: bool,
    #[serde(default)]
    is_service_account: bool,
}

impl User {
    fn active(&self, domain: u64, actor: &str) -> bool {
        let mut primary = self.organizations.iter().filter(|org| org.primary);
        self.user_id == actor
            && self.domain_id == domain
            && primary.next().is_some_and(|org| org.domain_id == domain)
            && primary.next().is_none()
            && !self.is_pending
            && !self.is_awaiting
            && !self.is_suspended
            && !self.is_deleted
            && !self.is_bot
            && !self.is_guest
            && !self.is_external
            && !self.is_service_account
            && !self.leave_of_absence.is_leave_of_absence
    }
}

enum Failure {
    Denied,
    Unavailable,
}

async fn read<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, Failure> {
    let mut response = request.send().await.map_err(|_| Failure::Unavailable)?;
    match response.status() {
        StatusCode::OK => (),
        StatusCode::UNAUTHORIZED | StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => {
            return Err(Failure::Unavailable);
        }
        status if status.is_server_error() => return Err(Failure::Unavailable),
        _ => return Err(Failure::Denied),
    }
    if !json(response.headers())
        || response
            .content_length()
            .is_some_and(|n| n > MAX_REPLY as u64)
    {
        return Err(Failure::Denied);
    }
    let mut bytes = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Unavailable)? {
        if chunk.len() > MAX_REPLY - bytes.len() {
            return Err(Failure::Denied);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| Failure::Denied)
}

async fn member(client: &Client, path: &str, actor: &str) -> Result<bool, Failure> {
    let mut seen = HashSet::new();
    let mut cursors = HashSet::new();
    let mut cursor = None;
    // Read through the terminal page even after a match; an incomplete or
    // contradictory grant list cannot authorize work.
    for _ in 0..10 {
        let mut request = client.get(path).query(&[("count", 100)]);
        if let Some(value) = cursor {
            request = request.query(&[("cursor", value)]);
        }
        let page: Members = read(request).await?;
        if page.members.len() > 100 {
            return Ok(false);
        }
        for id in page.members {
            // Also excludes the provider's "All users" sentinel.
            if !user_id(&id) || !seen.insert(id) {
                return Ok(false);
            }
        }
        let Some(next) = page.response_meta_data.next_cursor else {
            return Ok(seen.contains(actor));
        };
        if !(1..=4096).contains(&next.len())
            || !next.bytes().all(|b| b.is_ascii_graphic())
            || !cursors.insert(next.clone())
        {
            return Ok(false);
        }
        cursor = Some(next);
    }
    Ok(false)
}

async fn verify(
    origin: &str,
    token: &str,
    bot: u64,
    domain: u64,
    audience: &str,
    actor: &str,
) -> Result<bool, Failure> {
    if !valid_ids(bot, domain)
        || !user_id(actor)
        || !audience.starts_with("https://")
        || !(1..=8192).contains(&token.len())
        || !token.bytes().all(|b| b.is_ascii_graphic())
    {
        return Ok(false);
    }
    let raw = Zeroizing::new(format!("Bearer {token}"));
    let mut auth = header::HeaderValue::from_str(&raw).map_err(|_| Failure::Denied)?;
    auth.set_sensitive(true);
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, auth);
    let client = Client::builder()
        .default_headers(headers)
        .https_only(origin == ORIGIN)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|_| Failure::Unavailable)?;

    let path = format!("{origin}/v1.0/bots/{bot}");
    let details: Bot = read(client.get(&path)).await?;
    if details.bot_id != bot
        || details.allow_domains != [domain]
        || !details.enable_callback
        || details.enable_group_join
        || details.channel_events != ["message"]
        || details.callback_events != ["text"]
        || details.callback_url != audience
    {
        return Ok(false);
    }
    let domains: Domains = read(
        client
            .get(format!("{path}/domains"))
            .query(&[("count", 100)]),
    )
    .await?;
    let [entry] = domains.domains.as_slice() else {
        return Ok(false);
    };
    if entry.domain_id != domain
        || !entry.allow_to_selected_member
        || domains.response_meta_data.next_cursor.is_some()
        || !member(&client, &format!("{path}/domains/{domain}/members"), actor).await?
    {
        return Ok(false);
    }
    let profile: User = read(client.get(format!("{origin}/v1.0/users/{actor}"))).await?;
    Ok(profile.active(domain, actor))
}

/// None means the read could be retried (including after access-token refresh).
/// Never reuse old evidence when a fresh authorization check is unavailable.
pub(super) async fn check(
    token: &str,
    bot: u64,
    domain: u64,
    audience: &str,
    actor: &str,
) -> Option<bool> {
    checked(ORIGIN, token, bot, domain, audience, actor).await
}

async fn checked(
    origin: &str,
    token: &str,
    bot: u64,
    domain: u64,
    audience: &str,
    actor: &str,
) -> Option<bool> {
    let reads = verify(origin, token, bot, domain, audience, actor);
    match tokio::time::timeout(Duration::from_secs(5), reads).await {
        Ok(Ok(active)) => Some(active),
        Ok(Err(Failure::Denied)) => Some(false),
        Ok(Err(Failure::Unavailable)) | Err(_) => None,
    }
}

#[cfg(test)]
pub(super) async fn check_at(
    base: &str,
    token: &str,
    bot: u64,
    domain: u64,
    audience: &str,
    actor: &str,
) -> Option<bool> {
    let port = base
        .strip_prefix("http://127.0.0.1:")
        .and_then(|s| s.parse::<u16>().ok());
    if !port.is_some_and(|p| p != 0 && base == format!("http://127.0.0.1:{p}")) {
        return Some(false);
    }
    checked(base, token, bot, domain, audience, actor).await
}
