//! Delegated, renewable read access for personal knowledge sources.
//! OAuth proves a provider account, not local employee consent. The caller
//! owns browser state, confirmation, credential sealing and refresh fencing.
//!
//! Narrow confidential-client profiles; live tenant qualification is separate.
//! Provider references: Google's OAuth2Client (S256 and code_verifier) and
//! OpenID UserInfo; Entra v2 authorization code flow and Graph organization
//! projection with User.Read; Linear's modern OAuth user flow and Viewer.
//! <https://github.com/googleapis/google-auth-library-nodejs/blob/main/src/auth/oauth2client.ts>
//! <https://developers.google.com/identity/openid-connect/openid-connect>
//! <https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow>
//! <https://learn.microsoft.com/en-us/graph/api/organization-list>
//! <https://linear.app/developers/oauth-2-0-authentication>
//! <https://github.com/linear/linear/blob/master/packages/sdk/src/schema.graphql>

use axum::body::Bytes;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Duration, Utc};
use openemployee_store::{Error, checked_endpoint};
use reqwest::{Client, RequestBuilder, Url, header};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, time::Duration as Timeout};
use uuid::Uuid;
use zeroize::Zeroizing;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod tests;

const GOOGLE_LOGIN: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";
const GOOGLE_ACCOUNT: &str = "https://openidconnect.googleapis.com/v1/userinfo";
const GOOGLE_EMAIL: &str = "https://www.googleapis.com/auth/userinfo.email";
const DRIVE_READ: &str = "https://www.googleapis.com/auth/drive.readonly";
const GMAIL_READ: &str = "https://www.googleapis.com/auth/gmail.readonly";
const GRAPH: &str = "https://graph.microsoft.com/v1.0";
const LINEAR: &str = "https://api.linear.app";
const BODY_LIMIT: usize = 64 * 1024;

pub(crate) struct Config<'a> {
    pub provider: &'a str,
    pub endpoint: &'a str,
    pub tenant: &'a str,
    pub client_id: &'a str,
    pub client_secret: &'a str,
    pub redirect_uri: &'a str,
}

// Deliberately neither Debug nor Serialize. The only long-lived copies
// returned to the caller are zeroized on drop.
pub(crate) struct Tokens {
    pub subject: String,
    /// Employee-facing hint only. Never match, authorize or renew by this value.
    pub account_label: Option<String>,
    pub access_token: Zeroizing<String>,
    pub refresh_token: Zeroizing<String>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Provider {
    Drive,
    Gmail,
    Graph,
    Linear,
}

enum Grant<'a> {
    Code { code: &'a str, verifier: &'a str },
    Refresh { token: &'a str, subject: &'a str },
}

fn configuration() -> Error {
    Error::Invalid("personal authorization settings")
}

fn text(value: &str, limit: usize) -> bool {
    !value.is_empty() && value.len() <= limit && value.bytes().all(|b| b.is_ascii_graphic())
}

fn nonce(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn domain(value: &str) -> bool {
    value.len() <= 253
        && value.contains('.')
        && value.split('.').all(|part| {
            (1..=63).contains(&part.len())
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        && value.parse::<std::net::IpAddr>().is_err()
}

fn canonical_id(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|id| !id.is_nil() && id.to_string() == value)
}

fn account_label(value: &str) -> bool {
    let Some((name, host)) = value.split_once('@') else {
        return false;
    };
    text(value, 254)
        && (1..=64).contains(&name.len())
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains("..")
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+' | b'#' | b'%')
        })
        && domain(&host.to_ascii_lowercase())
}

impl Provider {
    fn required(self) -> &'static [&'static str] {
        match self {
            Self::Drive => &["openid", "email", DRIVE_READ],
            Self::Gmail => &["openid", "email", GMAIL_READ],
            Self::Graph => &["User.Read", "Mail.Read", "offline_access"],
            Self::Linear => &["read"],
        }
    }

    fn valid_subject(self, value: &str) -> bool {
        match self {
            Self::Drive | Self::Gmail => {
                text(value, 255)
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            }
            Self::Graph | Self::Linear => canonical_id(value),
        }
    }

    fn check_scopes(self, raw: &str) -> Result<(), Error> {
        if !raw.is_ascii() || raw.len() > 2048 {
            return Err(Error::Denied);
        }
        let mut actual = BTreeSet::new();
        for scope in raw.split(' ') {
            let name = match self {
                Self::Drive | Self::Gmail if scope == GOOGLE_EMAIL => "email",
                Self::Graph => {
                    // Entra may qualify resource permissions with the Graph URI.
                    let short = scope
                        .strip_prefix("https://graph.microsoft.com/")
                        .or_else(|| scope.strip_prefix("https%3A%2F%2Fgraph.microsoft.com%2F"))
                        .unwrap_or(scope);
                    if short.eq_ignore_ascii_case("User.Read") {
                        "User.Read"
                    } else if short.eq_ignore_ascii_case("Mail.Read") {
                        "Mail.Read"
                    } else if scope == "offline_access" {
                        scope
                    } else {
                        return Err(Error::Denied);
                    }
                }
                _ => scope,
            };
            if !self.required().contains(&name) || !actual.insert(name) {
                return Err(Error::Denied);
            }
        }
        // offline_access requests a refresh token, not a resource permission.
        // Graph commonly omits it from the access token's returned scope.
        if self
            .required()
            .iter()
            .any(|s| *s != "offline_access" && !actual.contains(s))
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

impl Config<'_> {
    fn profile(&self) -> Result<Provider, Error> {
        let (provider, endpoint) = match self.provider {
            "google.drive" => (Provider::Drive, "https://www.googleapis.com/drive/v3"),
            "google.gmail" => (Provider::Gmail, "https://gmail.googleapis.com/gmail/v1"),
            "microsoft.graph" => (Provider::Graph, GRAPH),
            "linear" => (Provider::Linear, LINEAR),
            _ => return Err(configuration()),
        };
        let callback = checked_endpoint(self.redirect_uri).map_err(|_| configuration())?;
        let expected = format!("/api/v1/knowledge/oauth/{}/callback", self.provider);
        if self.endpoint.strip_suffix('/').unwrap_or(self.endpoint) != endpoint
            || !text(self.redirect_uri, 2048)
            || callback.scheme() != "https"
            || callback.as_str() != self.redirect_uri
            || callback.path() != expected
            || !text(self.client_id, 256)
            || !self
                .client_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            || !text(self.client_secret, 4096)
            || match provider {
                Provider::Drive | Provider::Gmail => !domain(self.tenant),
                Provider::Graph | Provider::Linear => !canonical_id(self.tenant),
            }
        {
            return Err(configuration());
        }
        Ok(provider)
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        self.profile().map(|_| ())
    }

    pub(crate) fn scopes(&self) -> Result<Vec<String>, Error> {
        Ok(self
            .profile()?
            .required()
            .iter()
            .map(|s| (*s).to_owned())
            .collect())
    }

    pub(crate) fn authorize(&self, state: &str, verifier: &str) -> Result<String, Error> {
        let provider = self.profile()?;
        if !nonce(state) || !nonce(verifier) || state == verifier {
            return Err(configuration());
        }
        let mut url = match provider {
            Provider::Drive | Provider::Gmail => Url::parse(GOOGLE_LOGIN),
            Provider::Graph => Url::parse(&format!(
                "https://login.microsoftonline.com/{}/oauth2/v2.0/authorize",
                self.tenant
            )),
            Provider::Linear => Url::parse("https://linear.app/oauth/authorize"),
        }
        .map_err(|_| configuration())?;
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", self.client_id),
            ("redirect_uri", self.redirect_uri),
            ("state", state),
            ("scope", &provider.required().join(" ")),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        match provider {
            Provider::Drive | Provider::Gmail => {
                url.query_pairs_mut().extend_pairs([
                    ("access_type", "offline"),
                    ("prompt", "consent"),
                    ("include_granted_scopes", "false"),
                    ("hd", self.tenant),
                ]);
            }
            Provider::Graph => {
                url.query_pairs_mut()
                    .extend_pairs([("response_mode", "query"), ("prompt", "select_account")]);
            }
            Provider::Linear => {
                url.query_pairs_mut()
                    .extend_pairs([("actor", "user"), ("prompt", "consent")]);
            }
        }
        Ok(url.into())
    }

    pub(crate) async fn exchange(&self, code: &str, verifier: &str) -> Result<Tokens, Error> {
        self.obtain(Grant::Code { code, verifier }, Transport::new()?)
            .await
    }

    pub(crate) async fn refresh(
        &self,
        refresh_token: &str,
        expected_subject: &str,
    ) -> Result<Tokens, Error> {
        self.obtain(
            Grant::Refresh {
                token: refresh_token,
                subject: expected_subject,
            },
            Transport::new()?,
        )
        .await
    }

    #[cfg(test)]
    pub(crate) async fn exchange_at(
        &self,
        code: &str,
        verifier: &str,
        base: &str,
    ) -> Result<Tokens, Error> {
        self.obtain(Grant::Code { code, verifier }, Transport::fixture(base)?)
            .await
    }

    #[cfg(all(
        test,
        not(feature = "ci-test-jobs"),
        not(feature = "ci-test-rest-other")
    ))]
    pub(crate) async fn refresh_at(
        &self,
        refresh_token: &str,
        expected_subject: &str,
        base: &str,
    ) -> Result<Tokens, Error> {
        self.obtain(
            Grant::Refresh {
                token: refresh_token,
                subject: expected_subject,
            },
            Transport::fixture(base)?,
        )
        .await
    }

    async fn obtain(&self, grant: Grant<'_>, transport: Transport) -> Result<Tokens, Error> {
        let provider = self.profile()?;
        let scope = provider.required().join(" ");
        let mut fields = vec![
            ("client_id", self.client_id),
            ("client_secret", self.client_secret),
        ];
        match grant {
            Grant::Code { code, verifier } => {
                if !text(code, 8192) || !nonce(verifier) {
                    return Err(Error::Denied);
                }
                fields.extend([
                    ("grant_type", "authorization_code"),
                    ("code", code),
                    ("redirect_uri", self.redirect_uri),
                    ("code_verifier", verifier),
                ]);
            }
            Grant::Refresh { token, subject } => {
                if !text(token, 16384) || !provider.valid_subject(subject) {
                    return Err(Error::Denied);
                }
                fields.extend([("grant_type", "refresh_token"), ("refresh_token", token)]);
            }
        }
        let endpoint = match provider {
            Provider::Drive | Provider::Gmail => GOOGLE_TOKEN.to_owned(),
            Provider::Graph => {
                fields.push(("scope", scope.as_str()));
                format!(
                    "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
                    self.tenant
                )
            }
            Provider::Linear => format!("{LINEAR}/oauth/token"),
        };
        // Reserve the maximum percent-encoded length before writing any
        // secret: reallocating would leave copies outside the zeroizing owner.
        let capacity = fields.iter().map(|(k, v)| k.len() + 2 + 3 * v.len()).sum();
        let body = url::form_urlencoded::Serializer::new(String::with_capacity(capacity))
            .extend_pairs(fields)
            .finish();
        let request = transport
            .client
            .post(transport.endpoint(&endpoint)?)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Bytes::from_owner(Zeroizing::new(body.into_bytes())));
        let started = Utc::now();
        let result: TokenReply = bounded(request).await?;
        if result.error.is_some()
            || !result.token_type.eq_ignore_ascii_case("bearer")
            || !text(&result.access_token.0, 16384)
            || !(1..=86400).contains(&result.expires_in)
        {
            return Err(Error::Denied);
        }
        provider.check_scopes(&result.scope)?;
        // Google normally omits a replacement on refresh. An absent initial
        // grant cannot establish a renewable connection. Linear and Entra
        // must provide a replacement on every successful rotation.
        let refresh_token = match (result.refresh_token, &grant) {
            (Some(Secret(value)), _) if text(&value, 16384) => value,
            (None, Grant::Refresh { token, .. })
                if matches!(provider, Provider::Drive | Provider::Gmail) =>
            {
                Zeroizing::new((*token).to_owned())
            }
            _ => return Err(Error::Denied),
        };
        let access_token = result.access_token.0;
        if access_token == refresh_token
            || access_token.as_str() == self.client_secret
            || refresh_token.as_str() == self.client_secret
        {
            return Err(Error::Denied);
        }
        if let Grant::Refresh { token, .. } = grant
            && matches!(provider, Provider::Linear | Provider::Graph)
            && refresh_token.as_str() == token
        {
            return Err(Error::Denied);
        }
        let expires_at = started + Duration::seconds(result.expires_in);
        let (subject, label) = transport
            .subject(provider, self.tenant, &access_token)
            .await?;
        if !provider.valid_subject(&subject)
            || expires_at <= Utc::now()
            || [
                access_token.as_str(),
                refresh_token.as_str(),
                self.client_secret,
            ]
            .contains(&subject.as_str())
            || matches!(grant, Grant::Refresh {subject:expected, ..} if expected != subject)
        {
            return Err(Error::Denied);
        }
        Ok(Tokens {
            subject,
            account_label: label.filter(|value| {
                account_label(value)
                    && ![
                        access_token.as_str(),
                        refresh_token.as_str(),
                        self.client_secret,
                    ]
                    .iter()
                    .any(|token| value.contains(token))
            }),
            access_token,
            refresh_token,
            expires_at,
        })
    }
}

struct Secret(Zeroizing<String>);

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|value| Self(Zeroizing::new(value)))
    }
}

#[derive(Deserialize)]
struct TokenReply {
    access_token: Secret,
    token_type: String,
    refresh_token: Option<Secret>,
    scope: String,
    expires_in: i64,
    error: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct WorkspaceAccount {
    sub: String,
    hd: String,
    email_verified: bool,
    email: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphAccount {
    id: String,
    user_principal_name: Option<String>,
}

#[derive(Deserialize)]
struct Identifier {
    id: String,
}

#[derive(Deserialize)]
struct Directory {
    value: Vec<Identifier>,
    #[serde(rename = "@odata.nextLink")]
    next: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct LinearResult {
    data: LinearData,
    errors: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct LinearData {
    viewer: Viewer,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Viewer {
    id: String,
    email: Option<String>,
    active: bool,
    app: bool,
    is_me: bool,
    organization: Identifier,
}

async fn bounded<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, Error> {
    let mut response = request
        .header(header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| Error::Denied)?;
    if response.status() != reqwest::StatusCode::OK
        || response
            .content_length()
            .is_some_and(|n| n > BODY_LIMIT as u64)
        || !response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .is_some_and(|v| {
                v.trim().eq_ignore_ascii_case("application/json")
                    || v.trim()
                        .eq_ignore_ascii_case("application/graphql-response+json")
            })
    {
        return Err(Error::Denied);
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(BODY_LIMIT));
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Denied)? {
        if bytes.len().saturating_add(chunk.len()) > BODY_LIMIT {
            return Err(Error::Denied);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| Error::Denied)
}

struct Transport {
    client: Client,
    #[cfg(test)]
    fixture: Option<Url>,
}

impl Transport {
    fn new() -> Result<Self, Error> {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Timeout::from_secs(3))
            .timeout(Timeout::from_secs(8))
            .build()
            .map_err(|_| Error::Denied)?;
        Ok(Self {
            client,
            #[cfg(test)]
            fixture: None,
        })
    }

    #[cfg(test)]
    fn fixture(base: &str) -> Result<Self, Error> {
        let url = checked_endpoint(base).map_err(|_| configuration())?;
        if url.scheme() != "http"
            || url.host_str() != Some("127.0.0.1")
            || url.port().is_none()
            || url.path() != "/"
        {
            return Err(configuration());
        }
        Ok(Self {
            fixture: Some(url),
            ..Self::new()?
        })
    }

    fn endpoint(&self, address: &str) -> Result<Url, Error> {
        let url = Url::parse(address).map_err(|_| configuration())?;
        #[cfg(test)]
        if let Some(base) = &self.fixture {
            let mut test = base.clone();
            test.set_path(url.path());
            test.set_query(url.query());
            return Ok(test);
        }
        Ok(url)
    }

    async fn subject(
        &self,
        provider: Provider,
        tenant: &str,
        access: &str,
    ) -> Result<(String, Option<String>), Error> {
        let raw = Zeroizing::new(format!("Bearer {access}").into_bytes());
        let mut authorization = header::HeaderValue::from_maybe_shared(Bytes::from_owner(raw))
            .map_err(|_| Error::Denied)?;
        authorization.set_sensitive(true);
        let get = |address: &str| -> Result<RequestBuilder, Error> {
            Ok(self
                .client
                .get(self.endpoint(address)?)
                .header(header::AUTHORIZATION, authorization.clone()))
        };
        match provider {
            Provider::Drive | Provider::Gmail => {
                // hd on the login URL is only a hint. Do not derive membership
                // from the email suffix or an unverified ID-token payload.
                let person: WorkspaceAccount = bounded(get(GOOGLE_ACCOUNT)?).await?;
                if person.hd != tenant || !person.email_verified {
                    return Err(Error::Denied);
                }
                Ok((person.sub, person.email))
            }
            Provider::Graph => {
                // User.Read permits the organization id projection without
                // granting access to the rest of the tenant directory.
                let person: GraphAccount = bounded(get(
                    "https://graph.microsoft.com/v1.0/me?$select=id,userPrincipalName",
                )?)
                .await?;
                let directory: Directory = bounded(get(
                    "https://graph.microsoft.com/v1.0/organization?$select=id",
                )?)
                .await?;
                if directory.next.is_some()
                    || directory.value.len() != 1
                    || directory.value[0].id != tenant
                {
                    return Err(Error::Denied);
                }
                Ok((person.id, person.user_principal_name))
            }
            Provider::Linear => {
                let request = self.client.post(self.endpoint("https://api.linear.app/graphql")?)
                    .header(header::AUTHORIZATION,authorization)
                    .json(&serde_json::json!({"query":"query CurrentMember { viewer { id email active app isMe organization { id } } }"}));
                let result: LinearResult = bounded(request).await?;
                let person = result.data.viewer;
                if result.errors.is_some()
                    || person.app
                    || !person.active
                    || !person.is_me
                    || person.organization.id != tenant
                {
                    return Err(Error::Denied);
                }
                Ok((person.id, person.email))
            }
        }
    }
}
