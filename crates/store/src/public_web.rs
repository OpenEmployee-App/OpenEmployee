use crate::Error;
use openemployee_domain::Effect;
use url::Url;

pub fn page_url(effect: &Effect) -> Result<Url, Error> {
    let raw = effect
        .arguments
        .get("url")
        .and_then(|v| v.as_str())
        .ok_or(Error::Invalid("page URL"))?;
    if effect.capability != "web.read"
        || effect.arguments.len() != 1
        || raw.len() > 4096
        || raw
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(Error::Invalid("page URL"));
    }
    let url = Url::parse(raw).map_err(|_| Error::Invalid("page URL"))?;
    let host = url.domain().ok_or(Error::Invalid("public hostname"))?;
    let allowed = &effect.target.resource;
    if url.scheme() != "https"
        || url.port().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !host.contains('.')
        || host.len() > 253
        || host.split('.').any(|part| {
            part.is_empty()
                || part.len() > 63
                || part.starts_with('-')
                || part.ends_with('-')
                || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        || [
            ".local",
            ".localhost",
            ".internal",
            ".invalid",
            ".onion",
            ".test",
            ".home.arpa",
        ]
        .iter()
        .any(|suffix| host.ends_with(suffix))
        || (allowed != "public" && allowed != host)
    {
        return Err(Error::Denied);
    }
    Ok(url)
}
