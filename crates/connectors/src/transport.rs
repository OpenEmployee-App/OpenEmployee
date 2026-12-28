use super::{Error, Result, check_id};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{RequestBuilder, StatusCode, Url, header::HeaderValue};
use serde_json::Value;
use std::{net::IpAddr, time::Duration};
use zeroize::Zeroizing;

mod strict;

pub(super) struct Transport {
    base: Url,
    http: reqwest::Client,
    auth: Option<HeaderValue>,
    signing: Option<super::sigv4::Signing>,
    protected: Vec<Zeroizing<String>>,
    #[cfg(test)]
    pub(super) page_fixture: Option<super::tls_fixture::Endpoint>,
}

impl Transport {
    pub(super) fn new(endpoint: &str, credential: &str, provider: &str) -> Result<Self> {
        let wikipedia = provider == "wikipedia";
        let public = matches!(provider, "web" | "google.sites");
        let base = Url::parse(endpoint).map_err(|_| Error::InvalidInput)?;
        let host = base.host_str().ok_or(Error::InvalidInput)?;
        let loopback = host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if !(base.scheme() == "https" || base.scheme() == "http" && loopback)
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || (wikipedia && !loopback && !host.ends_with(".wikipedia.org"))
            || (public && !credential.is_empty())
            || (!public && !wikipedia && credential.is_empty())
            || credential.len() > 16384
            || credential.chars().any(char::is_whitespace)
        {
            return Err(Error::InvalidInput);
        }
        let mut protected = Vec::new();
        let signing = if matches!(provider, "s3" | "r2" | "oci.storage") {
            Some(super::sigv4::Signing::parse(
                provider,
                credential,
                &mut protected,
            )?)
        } else {
            None
        };
        let mut headers = reqwest::header::HeaderMap::new();
        if matches!(provider, "discourse" | "xenforo" | "document360" | "axero") {
            let (header, secret) = if provider == "discourse" {
                let (user, key) = credential
                    .split_once(':')
                    .filter(|(u, k)| !u.is_empty() && !k.is_empty())
                    .ok_or(Error::InvalidInput)?;
                headers.insert(
                    "api-username",
                    HeaderValue::from_str(user).map_err(|_| Error::InvalidInput)?,
                );
                ("api-key", key)
            } else if provider == "document360" {
                ("api_token", credential)
            } else if provider == "axero" {
                ("rest-api-key", credential)
            } else {
                ("xf-api-key", credential)
            };
            let mut value = HeaderValue::from_str(secret).map_err(|_| Error::InvalidInput)?;
            value.set_sensitive(true);
            headers.insert(header, value);
            protected.push(Zeroizing::new(secret.to_owned()));
        }
        let auth = if credential.is_empty() || signing.is_some() || !headers.is_empty() {
            None
        } else {
            protected.push(Zeroizing::new(credential.to_owned()));
            let header = match provider {
                "discord" => Zeroizing::new(format!("Bot {credential}")),
                "slab" => Zeroizing::new(credential.to_owned()),
                "zulip" | "gong" | "testrail" | "guru" | "highspot" => {
                    let (_, secret) = credential
                        .split_once(':')
                        .filter(|(user, key)| !user.is_empty() && !key.is_empty())
                        .ok_or(Error::InvalidInput)?;
                    protected.push(Zeroizing::new(secret.to_owned()));
                    let encoded = Zeroizing::new(STANDARD.encode(credential));
                    let header = Zeroizing::new(format!("Basic {}", encoded.as_str()));
                    protected.push(encoded);
                    header
                }
                "freshdesk" => {
                    if credential.contains(':') {
                        return Err(Error::InvalidInput);
                    }
                    let pair = Zeroizing::new(format!("{credential}:X"));
                    let encoded = Zeroizing::new(STANDARD.encode(pair.as_bytes()));
                    let header = Zeroizing::new(format!("Basic {}", encoded.as_str()));
                    protected.push(encoded);
                    header
                }
                "bookstack" => {
                    let (_, secret) = credential
                        .split_once(':')
                        .filter(|(id, key)| !id.is_empty() && !key.is_empty() && !key.contains(':'))
                        .ok_or(Error::InvalidInput)?;
                    protected.push(Zeroizing::new(secret.to_owned()));
                    Zeroizing::new(format!("Token {credential}"))
                }
                _ => Zeroizing::new(format!("Bearer {credential}")),
            };
            let mut value = HeaderValue::from_str(&header).map_err(|_| Error::InvalidInput)?;
            value.set_sensitive(true);
            Some(value)
        };
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(5))
            .user_agent("OpenEmployee/knowledge-v1 (https://openemployee.app/)")
            .build()
            .map_err(|_| Error::Unavailable)?;
        Ok(Self {
            base,
            http,
            auth,
            signing,
            protected,
            #[cfg(test)]
            page_fixture: None,
        })
    }

    pub(super) fn endpoint(&self) -> &Url {
        &self.base
    }

    pub(super) fn url(&self, parts: &[&str]) -> Result<Url> {
        let mut url = self.base.clone();
        let mut path = url.path_segments_mut().map_err(|_| Error::InvalidInput)?;
        path.pop_if_empty();
        for part in parts {
            check_id(part)?;
            path.push(part);
        }
        drop(path);
        Ok(url)
    }

    pub(super) fn get(&self, parts: &[&str]) -> Result<RequestBuilder> {
        Ok(self.http.get(self.url(parts)?))
    }

    pub(super) fn head(&self, parts: &[&str]) -> Result<RequestBuilder> {
        Ok(self.http.head(self.url(parts)?))
    }

    pub(super) fn gcs_object(&self, key: &str) -> Result<RequestBuilder> {
        let mut url = self.url(&["o"])?;
        // The JSON API treats the entire key (including '/') as one segment.
        url.path_segments_mut()
            .map_err(|_| Error::InvalidInput)?
            .push(key);
        Ok(self.http.get(url))
    }

    pub(super) fn post(&self, parts: &[&str]) -> Result<RequestBuilder> {
        Ok(self.http.post(self.url(parts)?))
    }

    pub(super) fn testrail(&self, operation: &str, id: Option<u64>) -> Result<RequestBuilder> {
        if !matches!(
            operation,
            "get_projects" | "get_suites" | "get_cases" | "get_suite" | "get_case"
        ) {
            return Err(Error::Unsupported);
        }
        let mut url = self.url(&["index.php"])?;
        let path = match id {
            Some(id) => format!("/api/v2/{operation}/{id}"),
            None => format!("/api/v2/{operation}"),
        };
        url.set_query(Some(&path));
        Ok(self.http.get(url))
    }

    pub(super) async fn dropbox_text(&self, id: &str) -> Result<String> {
        let mut endpoint = self.url(&["files", "download"])?;
        if self.base.host_str() == Some("api.dropboxapi.com") {
            endpoint
                .set_host(Some("content.dropboxapi.com"))
                .map_err(|_| Error::InvalidInput)?;
        }
        let arg = serde_json::json!({"path":id}).to_string();
        self.text(self.http.post(endpoint).header("Dropbox-API-Arg", arg))
            .await
    }

    pub(super) async fn box_text(&self, id: &str, version: &str) -> Result<String> {
        let auth = self.auth.as_ref().ok_or(Error::InvalidInput)?;
        let response = self
            .get(&["files", id, "content"])?
            .query(&[("version", version)])
            .header(reqwest::header::AUTHORIZATION, auth.clone())
            .send()
            .await
            .map_err(|_| Error::Unavailable)?;
        if response.status() != StatusCode::FOUND {
            return Err(match response.status() {
                StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => Error::Denied,
                StatusCode::NOT_FOUND => Error::Missing,
                StatusCode::TOO_MANY_REQUESTS => Error::Throttled {
                    retry_after_seconds: None,
                },
                _ => Error::Unavailable,
            });
        }
        let target = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|h| h.to_str().ok())
            .ok_or(Error::Malformed)?;
        let url = self.base.join(target).map_err(|_| Error::Malformed)?;
        let box_host = url.scheme() == "https"
            && url.host_str() == Some("dl.boxcloud.com")
            && url.port_or_known_default() == Some(443);
        let fixture = self.base.scheme() == "http" && url.origin() == self.base.origin();
        if !(box_host || fixture)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::Denied);
        }
        let text = String::from_utf8(Self::bounded(self.http.get(url)).await?)
            .map_err(|_| Error::Malformed)?;
        self.check_text(&text)?;
        if text.contains(target) {
            return Err(Error::Malformed);
        }
        Ok(text)
    }

    pub(super) fn zoom_metadata(&self, id: &str) -> Result<RequestBuilder> {
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'+' | b'=' | b'-' | b'_'))
        {
            return Err(Error::InvalidInput);
        }
        // Zoom requires a second encoding pass for occurrence IDs containing a slash.
        let id = super::sigv4::encode(id);
        let id = if id.contains("%2F") {
            super::sigv4::encode(&id)
        } else {
            id
        };
        let mut url = self.url(&["meetings"])?;
        url.set_path(&format!("{}/{id}/transcript", url.path()));
        Ok(self.http.get(url))
    }

    pub(super) async fn zoom_text(&self, source: &str) -> Result<String> {
        let url = Url::parse(source).map_err(|_| Error::Malformed)?;
        let trusted = self
            .base
            .host_str()
            .is_some_and(|h| h.ends_with(".zoom.us"))
            && url
                .host_str()
                .is_some_and(|h| h == "zoom.us" || h.ends_with(".zoom.us"))
            && url.scheme() == "https"
            && url.port_or_known_default() == Some(443);
        let fixture = self.base.scheme() == "http" && self.base.origin() == url.origin();
        if !(trusted || fixture)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || !url.path().starts_with("/rec/meeting/transcript/download/")
        {
            return Err(Error::Denied);
        }
        let text = self.text(self.http.get(url)).await?;
        if text.trim().is_empty() || text.contains(source) {
            return Err(Error::Malformed);
        }
        Ok(text)
    }

    pub(super) async fn signed_text(
        &self,
        key: Option<&str>,
        params: &[(&str, &str)],
        etag: Option<&str>,
    ) -> Result<String> {
        let signing = self.signing.as_ref().ok_or(Error::InvalidInput)?;
        let request = signing.request(&self.http, self.url(&[])?, key, params, etag)?;
        let response = request.send().await.map_err(|_| Error::Unavailable)?;
        if response.status() == StatusCode::OK
            && let Some(expected) = etag
        {
            let mut tags = response.headers().get_all("etag").iter();
            let actual = tags.next().ok_or(Error::Malformed)?;
            if tags.next().is_some() {
                return Err(Error::Malformed);
            }
            if actual != expected {
                return Err(Error::Unavailable);
            }
        }
        if response.status() == StatusCode::BAD_REQUEST
            && params.iter().any(|(k, _)| *k == "continuation-token")
        {
            let bytes = Self::limited_body(response).await?;
            let raw = std::str::from_utf8(&bytes).map_err(|_| Error::Malformed)?;
            self.check_text(raw)?;
            return Err(if crate::s3::token_rejected(raw) {
                Error::CursorExpired
            } else {
                Error::Malformed
            });
        }
        let body =
            String::from_utf8(Self::consume(response).await?).map_err(|_| Error::Malformed)?;
        self.check_text(&body)?;
        Ok(body)
    }

    /// Return the bounded 404 document and the exact signed path (redirects
    /// are disabled). A successful response means the list missed a live key.
    pub(super) async fn signed_missing(&self, key: &str) -> Result<(String, String)> {
        let signing = self.signing.as_ref().ok_or(Error::InvalidInput)?;
        let request = signing.request(&self.http, self.url(&[])?, Some(key), &[], None)?;
        let response = request.send().await.map_err(|_| Error::Unavailable)?;
        match response.status() {
            StatusCode::OK => Err(Error::CursorExpired),
            StatusCode::NOT_FOUND => {
                let path = response.url().path().to_owned();
                let body = String::from_utf8(Self::limited_body(response).await?)
                    .map_err(|_| Error::Missing)?;
                self.check_text(&body)?;
                Ok((body, path))
            }
            _ => Self::consume(response).await.and(Err(Error::Malformed)),
        }
    }

    fn authenticated(&self, request: RequestBuilder) -> RequestBuilder {
        match &self.auth {
            Some(auth) => request.header(reqwest::header::AUTHORIZATION, auth.clone()),
            None => request,
        }
    }

    pub(super) async fn bytes(&self, request: RequestBuilder) -> Result<Vec<u8>> {
        Self::bounded(self.authenticated(request)).await
    }

    async fn bounded(request: RequestBuilder) -> Result<Vec<u8>> {
        let response = request.send().await.map_err(|_| Error::Unavailable)?;
        Self::consume(response).await
    }

    async fn consume(response: reqwest::Response) -> Result<Vec<u8>> {
        match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(Error::Denied),
            StatusCode::NOT_FOUND => return Err(Error::Missing),
            StatusCode::GONE => return Err(Error::CursorExpired),
            StatusCode::PRECONDITION_FAILED => return Err(Error::Unavailable),
            StatusCode::TOO_MANY_REQUESTS => {
                return Err(Error::Throttled {
                    retry_after_seconds: response
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok()?.parse().ok()),
                });
            }
            status if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT => {
                return Err(Error::Unavailable);
            }
            StatusCode::OK => (),
            _ => return Err(Error::Malformed),
        }
        Self::limited_body(response).await
    }

    async fn limited_body(mut response: reqwest::Response) -> Result<Vec<u8>> {
        const LIMIT: usize = 4 * 1024 * 1024;
        // No connector requests byte ranges. A fragment cannot prove the
        // contents of an object, a complete listing, or a typed absence.
        if response
            .headers()
            .contains_key(reqwest::header::CONTENT_RANGE)
        {
            return Err(Error::Malformed);
        }
        if response.content_length().is_some_and(|n| n > LIMIT as u64) {
            return Err(Error::ResponseTooLarge);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Unavailable)? {
            if bytes.len().saturating_add(chunk.len()) > LIMIT {
                return Err(Error::ResponseTooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    pub(super) async fn text(&self, request: RequestBuilder) -> Result<String> {
        let text = String::from_utf8(self.bytes(request).await?).map_err(|_| Error::Malformed)?;
        self.check_text(&text)?;
        Ok(text)
    }

    fn required(&self, response: &reqwest::Response, name: &str) -> Result<String> {
        let mut fields = response.headers().get_all(name).iter();
        let value = fields
            .next()
            .and_then(|v| v.to_str().ok())
            .filter(|v| !v.is_empty())
            .ok_or(Error::Malformed)?;
        self.check_text(value)?;
        if fields.next().is_some() {
            return Err(Error::Malformed);
        }
        Ok(value.to_owned())
    }

    pub(super) async fn azure_kind(&self, request: RequestBuilder) -> Result<String> {
        let response = self
            .authenticated(request)
            .send()
            .await
            .map_err(|_| Error::Unavailable)?;
        if response.status() != StatusCode::OK {
            return Self::consume(response).await.and(Err(Error::Malformed));
        }
        self.required(&response, "x-ms-resource-type")
    }

    pub(super) async fn generation_text(
        &self,
        request: RequestBuilder,
        generation: &str,
    ) -> Result<String> {
        let response = self
            .authenticated(request)
            .send()
            .await
            .map_err(|_| Error::Unavailable)?;
        if response.status() == StatusCode::OK
            && self.required(&response, "x-goog-generation")? != generation
        {
            return Err(Error::Unavailable);
        }
        let text =
            String::from_utf8(Self::consume(response).await?).map_err(|_| Error::Malformed)?;
        self.check_text(&text)?;
        Ok(text)
    }

    pub(super) async fn versioned_text(
        &self,
        request: RequestBuilder,
    ) -> Result<(String, String, Option<chrono::DateTime<chrono::Utc>>)> {
        let response = self
            .authenticated(request)
            .send()
            .await
            .map_err(|_| Error::Unavailable)?;
        if response.status() != StatusCode::OK {
            return Self::consume(response).await.and(Err(Error::Malformed));
        }
        let tag = self.required(&response, "etag")?;
        let when = response
            .headers()
            .get("last-modified")
            .and_then(|v| v.to_str().ok())
            .and_then(|date| chrono::DateTime::parse_from_rfc2822(date).ok())
            .map(|t| t.with_timezone(&chrono::Utc));
        let text =
            String::from_utf8(Self::consume(response).await?).map_err(|_| Error::Malformed)?;
        self.check_text(&text)?;
        Ok((text, tag, when))
    }

    /// Never forward a Graph bearer to the temporary download URL.
    pub(super) async fn graph_text(&self, signed: &str, source: &str) -> Result<String> {
        let url = Url::parse(signed).map_err(|_| Error::Malformed)?;
        let source = Url::parse(source).map_err(|_| Error::Malformed)?;
        let host = url.host_str().ok_or(Error::Malformed)?;
        let microsoft = url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && (host.ends_with(".files.1drv.com")
                || host.ends_with(".sharepoint.com") && url.origin() == source.origin());
        let fixture = self.base.scheme() == "http" && self.base.origin() == url.origin();
        if !(microsoft || fixture)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::Denied);
        }
        let bytes = Self::bounded(self.http.get(url)).await?;
        let text = String::from_utf8(bytes).map_err(|_| Error::Malformed)?;
        self.check_text(&text)?;
        if text.contains(signed) {
            return Err(Error::Malformed);
        }
        Ok(text)
    }

    pub(super) fn check_text(&self, text: &str) -> Result<()> {
        if self.protected.iter().any(|c| text.contains(c.as_str())) || text.contains('\0') {
            return Err(Error::Malformed);
        }
        Ok(())
    }

    pub(super) async fn fetch(&self, request: RequestBuilder) -> Result<Value> {
        let bytes = self.bytes(request).await?;
        self.decode(&bytes)
    }

    pub(super) async fn fetch_unique(&self, request: RequestBuilder) -> Result<Value> {
        let bytes = self.bytes(request).await?;
        self.checked_record(strict::decode(&bytes).map_err(|_| Error::Malformed)?)
    }

    /// Some listing APIs reject an obsolete page token with HTTP 400.
    /// Only a structured provider rejection can invalidate the checkpoint.
    pub(super) async fn fetch_continuation(
        &self,
        request: RequestBuilder,
        rejected: fn(&Value) -> bool,
    ) -> Result<Value> {
        self.fetch_checked(request, StatusCode::BAD_REQUEST, rejected)
            .await
    }

    pub(super) async fn fetch_conflict(
        &self,
        request: RequestBuilder,
        rejected: fn(&Value) -> bool,
    ) -> Result<Value> {
        self.fetch_checked(request, StatusCode::CONFLICT, rejected)
            .await
    }

    async fn fetch_checked(
        &self,
        request: RequestBuilder,
        status: StatusCode,
        rejected: fn(&Value) -> bool,
    ) -> Result<Value> {
        let response = self
            .authenticated(request)
            .send()
            .await
            .map_err(|_| Error::Unavailable)?;
        if response.status() == status {
            let data = self.decode(&Self::limited_body(response).await?)?;
            return Err(if rejected(&data) {
                Error::CursorExpired
            } else {
                Error::Malformed
            });
        }
        self.decode(&Self::consume(response).await?)
    }

    pub(super) async fn fetch_header(
        &self,
        request: RequestBuilder,
        name: &str,
    ) -> Result<(Value, Option<String>)> {
        let (data, mut headers) = self.fetch_headers(request, name).await?;
        if headers.len() > 1 {
            return Err(Error::Malformed);
        }
        Ok((data, headers.pop()))
    }

    pub(super) async fn fetch_headers(
        &self,
        request: RequestBuilder,
        name: &str,
    ) -> Result<(Value, Vec<String>)> {
        let (data, [headers]) = self.fetch_named(request, [name]).await?;
        Ok((data, headers))
    }

    pub(super) async fn fetch_named<const N: usize>(
        &self,
        request: RequestBuilder,
        names: [&str; N],
    ) -> Result<(Value, [Vec<String>; N])> {
        let response = self
            .authenticated(request)
            .send()
            .await
            .map_err(|_| Error::Unavailable)?;
        let mut result = std::array::from_fn(|_| Vec::new());
        for (headers, name) in result.iter_mut().zip(names) {
            for field in response.headers().get_all(name) {
                let value = field.to_str().map_err(|_| Error::Malformed)?;
                self.check_text(value)?;
                headers.push(value.to_owned());
            }
        }
        let bytes = Self::consume(response).await?;
        Ok((self.decode(&bytes)?, result))
    }

    fn decode(&self, bytes: &[u8]) -> Result<Value> {
        self.checked_record(serde_json::from_slice(bytes).map_err(|_| Error::Malformed)?)
    }

    fn checked_record(&self, data: Value) -> Result<Value> {
        if self.protected.iter().any(|c| reflected(&data, c)) {
            return Err(Error::Malformed);
        }
        Ok(data)
    }
}

// Check decoded JSON as well as property names. Provider errors never carry
// request URLs, headers, source text or raw bodies out of the adapter.
fn reflected(value: &Value, token: &str) -> bool {
    match value {
        Value::String(s) => s.contains(token),
        Value::Array(a) => a.iter().any(|v| reflected(v, token)),
        Value::Object(o) => o
            .iter()
            .any(|(k, v)| k.contains(token) || reflected(v, token)),
        _ => false,
    }
}
