use axum::http::HeaderMap;
use ring::hmac;

use super::Error;

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, Error> {
    let mut values = headers.get_all(name).iter();
    let value = values
        .next()
        .map(|v| v.to_str())
        .transpose()
        .map_err(|_| Error::Signature)?;
    if values.next().is_some() {
        return Err(Error::Signature);
    }
    Ok(value)
}

fn check(
    algorithm: hmac::Algorithm,
    signature: &str,
    secret: &str,
    body: &[u8],
) -> Result<(), Error> {
    if signature.len() != algorithm.digest_algorithm().output_len() * 2
        || !signature
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(Error::Signature);
    }
    let bytes = hex::decode(signature).map_err(|_| Error::Signature)?;
    let key = hmac::Key::new(algorithm, secret.as_bytes());
    hmac::verify(&key, body, &bytes).map_err(|_| Error::Signature)
}

pub(super) fn verify(headers: &HeaderMap, secret: &str, body: &[u8]) -> Result<(), Error> {
    if secret.trim().is_empty() || secret.len() > 1024 {
        return Err(Error::Signature);
    }
    let legacy = single(headers, "x-spark-signature")?;
    // Never fall back to the compatibility header after a failed modern signature.
    if let Some(value) = single(headers, "x-webex-signature")? {
        let (mut sha256, mut sha512) = (false, false);
        for item in value.split(',') {
            let (name, digest) = item.trim().split_once('=').ok_or(Error::Signature)?;
            let algorithm = match name {
                "SHA-256" if !sha256 => {
                    sha256 = true;
                    hmac::HMAC_SHA256
                }
                "SHA-512" if !sha512 => {
                    sha512 = true;
                    hmac::HMAC_SHA512
                }
                _ => return Err(Error::Signature),
            };
            check(algorithm, digest, secret, body)?;
        }
        return Ok(());
    }
    check(
        hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
        legacy.ok_or(Error::Signature)?,
        secret,
        body,
    )
}
