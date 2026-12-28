//! Deliberately narrow AWS Signature V4 client: GET, empty payload, S3 only.
use super::*;
use hmac::{Hmac, KeyInit, Mac};
use reqwest::{
    RequestBuilder, Url,
    header::{AUTHORIZATION, HeaderMap, HeaderValue},
};
use std::fmt::Write;
use zeroize::{Zeroize, Zeroizing};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Signing {
    access_key_id: String,
    secret_access_key: String,
    region: String,
    session_token: Option<String>,
}

impl Drop for Signing {
    fn drop(&mut self) {
        self.access_key_id.zeroize();
        self.secret_access_key.zeroize();
        self.session_token.zeroize();
    }
}

pub(super) fn encode(value: &str) -> String {
    let mut result = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            result.push(b as char);
        } else {
            write!(result, "%{b:02X}").expect("String writes cannot fail");
        }
    }
    result
}

fn mac(key: &[u8], data: &str) -> Zeroizing<[u8; 32]> {
    let mut h = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    h.update(data.as_bytes());
    Zeroizing::new(h.finalize().into_bytes().into())
}

fn sensitive(value: &str) -> Result<HeaderValue> {
    let mut header = HeaderValue::from_str(value).map_err(|_| Error::InvalidInput)?;
    header.set_sensitive(true);
    Ok(header)
}

impl Signing {
    pub(super) fn parse(
        provider: &str,
        value: &str,
        protected: &mut Vec<Zeroizing<String>>,
    ) -> Result<Self> {
        let cfg: Self = serde_json::from_str(value).map_err(|_| Error::InvalidInput)?;
        if cfg.region.is_empty()
            || !cfg
                .region
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || (provider == "r2" && cfg.region != "auto")
            || cfg.access_key_id.is_empty()
            || !cfg
                .access_key_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(Error::InvalidInput);
        }
        for s in [&cfg.access_key_id, &cfg.secret_access_key]
            .into_iter()
            .chain(cfg.session_token.iter())
        {
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(Error::InvalidInput);
            }
            protected.push(Zeroizing::new(s.clone()));
        }
        Ok(cfg)
    }

    pub(super) fn request(
        &self,
        http: &reqwest::Client,
        mut url: Url,
        key: Option<&str>,
        params: &[(&str, &str)],
        etag: Option<&str>,
    ) -> Result<RequestBuilder> {
        if let Some(key) = key {
            if key.split('/').any(|part| matches!(part, "" | "." | "..")) {
                return Err(Error::InvalidInput);
            }
            let encoded = key.split('/').map(encode).collect::<Vec<_>>().join("/");
            url.set_path(&format!("{}/{}", url.path().trim_end_matches('/'), encoded));
        }
        if !params.is_empty() {
            let mut pairs = params
                .iter()
                .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
                .collect::<Vec<_>>();
            pairs.sort_unstable();
            url.set_query(Some(&pairs.join("&")));
        }
        let headers = self.sign(&url, &Utc::now().format("%Y%m%dT%H%M%SZ").to_string(), etag)?;
        Ok(http.get(url).headers(headers))
    }

    fn sign(&self, url: &Url, stamp: &str, etag: Option<&str>) -> Result<HeaderMap> {
        let day = stamp.get(..8).ok_or(Error::InvalidInput)?;
        let host = &url[url::Position::BeforeHost..url::Position::AfterPort];
        let payload = hex::encode(Sha256::digest([]));
        let mut headers = HeaderMap::new();
        let mut canonical = Zeroizing::new(format!("host:{host}\n"));
        let mut names = String::from("host");
        if let Some(tag) = etag {
            if !tag.starts_with('"') || !tag.ends_with('"') || tag.chars().any(char::is_whitespace)
            {
                return Err(Error::Malformed);
            }
            canonical.push_str(&format!("if-match:{tag}\n"));
            names.push_str(";if-match");
            headers.insert(
                "if-match",
                HeaderValue::from_str(tag).map_err(|_| Error::Malformed)?,
            );
        }
        canonical.push_str(&format!(
            "x-amz-content-sha256:{payload}\nx-amz-date:{stamp}\n"
        ));
        names.push_str(";x-amz-content-sha256;x-amz-date");
        headers.insert(
            "x-amz-content-sha256",
            HeaderValue::from_str(&payload).map_err(|_| Error::InvalidInput)?,
        );
        headers.insert(
            "x-amz-date",
            HeaderValue::from_str(stamp).map_err(|_| Error::InvalidInput)?,
        );
        if let Some(token) = &self.session_token {
            canonical.push_str("x-amz-security-token:");
            canonical.push_str(token);
            canonical.push('\n');
            names.push_str(";x-amz-security-token");
            headers.insert("x-amz-security-token", sensitive(token)?);
        }
        let request = Zeroizing::new(format!(
            "GET\n{}\n{}\n{}\n{names}\n{payload}",
            url.path(),
            url.query().unwrap_or(""),
            canonical.as_str()
        ));
        let scope = format!("{day}/{}/s3/aws4_request", self.region);
        let sign = format!(
            "AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}",
            hex::encode(Sha256::digest(request.as_bytes()))
        );
        let seed = Zeroizing::new(format!("AWS4{}", self.secret_access_key));
        let date = mac(seed.as_bytes(), day);
        let region = mac(date.as_ref(), &self.region);
        let service = mac(region.as_ref(), "s3");
        let signing = mac(service.as_ref(), "aws4_request");
        let signature = mac(signing.as_ref(), &sign);
        let auth = Zeroizing::new(format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={}",
            self.access_key_id,
            hex::encode(signature.as_ref())
        ));
        headers.insert(AUTHORIZATION, sensitive(&auth)?);
        Ok(headers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_time_request_matches_independent_hmac_vector() {
        let cfg=Signing::parse("s3",r#"{"access_key_id":"fixture-user","secret_access_key":"fixture-signing-secret","region":"us-east-1"}"#,&mut Vec::new()).unwrap();
        let url =
            Url::parse("https://test-bucket.s3.amazonaws.com/docs/quarter%20%232.txt").unwrap();
        let headers = cfg.sign(&url, "20261212T120000Z", None).unwrap();
        assert!(headers[AUTHORIZATION].to_str().unwrap().ends_with(
            "Signature=2ae9e357d79031d4aae03f770899eccd4f9cb56f49383130853610ef1cf9f157"
        ));
        assert!(headers[AUTHORIZATION].is_sensitive());
    }
}
