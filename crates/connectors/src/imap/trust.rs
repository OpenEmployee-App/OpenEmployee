//! Operator trust replaces the public roots only on the named mail server.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{collections::HashSet, ffi::OsString};
use tokio_rustls::rustls::pki_types::CertificateDer;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Trust {
    host: String,
    ca_der_base64: String,
}

pub(super) fn for_host(host: &str, config: Option<OsString>) -> Result<Option<RootCertStore>> {
    let Some(config) = config else {
        return Ok(None);
    };
    if config.len() > 96 * 1024 {
        return Err(Error::InvalidInput);
    }
    let entries: Vec<Trust> =
        serde_json::from_slice(config.as_encoded_bytes()).map_err(|_| Error::InvalidInput)?;
    if entries.is_empty() || entries.len() > 32 {
        return Err(Error::InvalidInput);
    }
    let mut seen = HashSet::new();
    let mut selected = None;
    for entry in entries {
        let name = entry.host.to_ascii_lowercase();
        if name.contains([':', '/']) || !seen.insert(name.clone()) {
            return Err(Error::InvalidInput);
        }
        validate_native_endpoint("imap", &format!("imaps://{name}"))?;
        let der = STANDARD
            .decode(entry.ca_der_base64)
            .map_err(|_| Error::InvalidInput)?;
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from(der))
            .map_err(|_| Error::InvalidInput)?;
        if name.eq_ignore_ascii_case(host) {
            selected = Some(roots);
        }
    }
    Ok(selected)
}
