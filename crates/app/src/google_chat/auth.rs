use axum::http::{HeaderMap, header};
use jsonwebtoken::{
    Algorithm, DecodingKey, Validation, decode, decode_header, get_current_timestamp,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod key_tests;

// Fixed Google OIDC discovery jwks_uri. Never follow a key URL from a token.
const JWKS: &str = "https://www.googleapis.com/oauth2/v3/certs";
const MAX_AGE: Duration = Duration::from_secs(300);
const REFRESH_AFTER: Duration = Duration::from_secs(30);
type Keys = BTreeMap<String, DecodingKey>;

#[derive(Default)]
struct Cache {
    keys: Keys,
    expires: Option<Instant>,
    refresh: Option<Instant>,
}

#[derive(Deserialize)]
struct Claims {
    email: String,
    email_verified: bool,
    sub: String,
    iat: u64,
    exp: u64,
    aud: String,
    iss: String,
}

fn bearer(headers: &HeaderMap) -> Option<(&str, String)> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let token = values.next()?.to_str().ok()?.strip_prefix("Bearer ")?;
    if values.next().is_some() || token.len() > 8192 || token.split('.').count() != 3 {
        return None;
    }
    let head = decode_header(token).ok()?;
    let id = head.kid?;
    if head.alg != Algorithm::RS256
        || head.jku.is_some()
        || head.jwk.is_some()
        || head.crit.is_some()
        || head.x5u.is_some()
        || head.x5c.is_some()
        || !super::component(&id)
    {
        return None;
    }
    Some((token, id))
}

fn public_keys(jwks: &Value) -> Option<Keys> {
    let all = jwks.get("keys")?.as_array()?;
    if !(1..=32).contains(&all.len()) {
        return None;
    }
    let mut keys = Keys::new();
    for key in all {
        let id = key.get("kid")?.as_str()?;
        let n = key.get("n")?.as_str()?;
        if !super::component(id)
            || key["kty"] != "RSA"
            || key["alg"] != "RS256"
            || key["use"] != "sig"
            || key["e"] != "AQAB"
            || !(342..=683).contains(&n.len())
        {
            return None;
        }
        let parsed = DecodingKey::from_rsa_components(n, "AQAB").ok()?;
        if keys.insert(id.to_owned(), parsed).is_some() {
            return None;
        }
    }
    Some(keys)
}

fn signed(audience: &str, service_account: &str, token: &str, key: &DecodingKey) -> bool {
    let Some(project) = service_account
        .strip_prefix("service-")
        .and_then(|s| s.strip_suffix("@gcp-sa-gsuiteaddons.iam.gserviceaccount.com"))
    else {
        return false;
    };
    if project.is_empty()
        || !project.bytes().all(|c| c.is_ascii_digit())
        || !audience.starts_with("https://")
    {
        return false;
    }
    // A single exact endpoint URL, including its path and trailing slash.
    // The project-number audience and shared legacy Chat service do not apply.
    let mut policy = Validation::new(Algorithm::RS256);
    policy.set_issuer(&["https://accounts.google.com", "accounts.google.com"]);
    policy.set_audience(&[audience]);
    policy.set_required_spec_claims(&["iss", "sub", "exp", "aud"]);
    policy.validate_nbf = true;
    policy.leeway = 0;
    let Ok(decoded) = decode::<Claims>(token, key, &policy) else {
        return false;
    };
    let c = decoded.claims;
    let now = get_current_timestamp();
    c.email_verified
        && c.email == service_account
        && c.aud == audience
        && !c.iss.is_empty()
        && !c.sub.is_empty()
        && c.sub.bytes().all(|v| v.is_ascii_digit())
        && c.exp > now
        && c.iat <= now + 60
        && c.iat < c.exp
        && c.exp - c.iat <= 3660
}

fn freshness(headers: &HeaderMap) -> Duration {
    let age = headers
        .get(header::AGE)
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let mut ttl = MAX_AGE;
    for line in headers.get_all(header::CACHE_CONTROL) {
        for directive in line.to_str().unwrap_or("").split(',') {
            let directive = directive.trim().to_ascii_lowercase();
            if matches!(directive.as_str(), "no-store" | "no-cache") {
                return Duration::ZERO;
            }
            if let Some(max) = directive.strip_prefix("max-age=") {
                let seconds = max.parse::<u64>().unwrap_or(0).saturating_sub(age);
                ttl = ttl.min(Duration::from_secs(seconds));
            }
        }
    }
    ttl
}

async fn fetch(endpoint: &str) -> Option<(Keys, Duration)> {
    let mut reply = reqwest::Client::builder()
        .https_only(!cfg!(test))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(4))
        .build()
        .ok()?
        .get(endpoint)
        .send()
        .await
        .ok()?;
    if reply.status() != reqwest::StatusCode::OK {
        return None;
    }
    let ttl = freshness(reply.headers());
    let mut body = Vec::new();
    while let Some(chunk) = reply.chunk().await.ok()? {
        if body.len() + chunk.len() > 65_536 {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some((public_keys(&serde_json::from_slice(&body).ok()?)?, ttl))
}

impl Cache {
    async fn resolve(&mut self, id: &str, endpoint: &str) -> Option<DecodingKey> {
        let now = Instant::now();
        if self.expires.is_some_and(|deadline| now < deadline)
            && let Some(key) = self.keys.get(id)
        {
            return Some(key.clone());
        }
        // Bound refreshes even when different requests carry unknown key IDs.
        // Failed refreshes never serve stale keys.
        if self.refresh.is_some_and(|next| now < next) {
            return None;
        }
        self.refresh = Some(now + REFRESH_AFTER);
        let (keys, ttl) = fetch(endpoint).await?;
        let key = keys.get(id).cloned();
        if ttl.is_zero() {
            self.keys.clear();
            self.expires = None;
        } else {
            self.keys = keys;
            self.expires = Some(now + ttl);
        }
        key
    }
}

pub(crate) async fn verify(audience: &str, service_account: &str, headers: &HeaderMap) -> bool {
    static CACHE: std::sync::OnceLock<Mutex<Cache>> = std::sync::OnceLock::new();
    let Some((token, id)) = bearer(headers) else {
        return false;
    };
    let cache = CACHE.get_or_init(Mutex::default);
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        cache.lock().await.resolve(&id, JWKS).await
    })
    .await;
    matches!(result, Ok(Some(key)) if signed(audience, service_account, token, &key))
}

// Isolated dispatcher fixtures use their own ephemeral keys. Do not mutate
// the process-wide cache or make a production endpoint configurable.
#[cfg(test)]
pub(crate) fn verify_with_jwks(
    audience: &str,
    service_account: &str,
    headers: &HeaderMap,
    jwks: &Value,
) -> bool {
    let Some((token, id)) = bearer(headers) else {
        return false;
    };
    public_keys(jwks)
        .and_then(|keys| keys.get(&id).cloned())
        .is_some_and(|key| signed(audience, service_account, token, &key))
}
