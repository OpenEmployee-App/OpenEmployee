//! Only carry a page number into the next pinned request. Never send
//! credentials to a pagination URL supplied by the repository.
use super::*;
use std::collections::BTreeSet;

impl Client {
    /// A missing issue or pull request may be private. Never infer that
    /// its old number is safe to retire solely from a 404 or redirect.
    pub async fn verify_repository_departure(&self, collection: &str, id: &str) -> Result<()> {
        let Backend::Http(client) = &self.0 else {
            return Err(Error::Unsupported);
        };
        if !matches!(client.provider, "github.issues" | "bitbucket") {
            return Err(Error::Unsupported);
        }
        match self.read_located(collection, id).await {
            Ok(_) => Err(Error::CursorExpired),
            Err(Error::CursorExpired) => Err(Error::Missing),
            Err(error) => Err(error),
        }
    }
}

pub(super) fn numbered<'a>(
    prefix: &'static str,
    scope: &'a str,
    cursor: Option<&str>,
) -> Result<scan_window::Window<'a>> {
    if let Some(raw) = cursor
        && !raw.starts_with(prefix)
    {
        numeric_page(Some(raw))?;
        return Err(Error::CursorExpired);
    }
    scan_window::Window::open(prefix, scope, cursor)
}

pub(super) fn next_url(
    base: &url::Url,
    raw: &str,
    current: u32,
    allowed: &[(&str, &str)],
) -> Result<String> {
    let url = base.join(raw).map_err(|_| Error::Malformed)?;
    if url.origin() != base.origin()
        || url.path() != base.path()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::Malformed);
    }
    let mut page = None;
    let mut seen = BTreeSet::new();
    for (k, v) in url.query_pairs() {
        if k == "page" && page.is_none() {
            page = Some(v.into_owned());
        } else if !allowed.contains(&(k.as_ref(), v.as_ref())) || !seen.insert((k, v)) {
            return Err(Error::Malformed);
        }
    }
    for (k, _) in &seen {
        if seen.iter().filter(|(key, _)| key == k).count()
            != allowed.iter().filter(|(key, _)| *key == k.as_ref()).count()
        {
            return Err(Error::Malformed);
        }
    }
    let page = page.ok_or(Error::Malformed)?;
    if page != (current + 1).to_string() || numeric_page(Some(&page)).is_err() {
        return Err(Error::Malformed);
    }
    Ok(page)
}

pub(super) fn next_link(fields: &[String]) -> Result<Option<&str>> {
    let mut next = None;
    for field in fields {
        let mut tail = field.as_str();
        loop {
            let (target, rest) = tail
                .trim()
                .strip_prefix('<')
                .and_then(|s| s.split_once('>'))
                .ok_or(Error::Malformed)?;
            let (attr, rest) = rest.split_once(',').unwrap_or((rest, ""));
            let rel = attr
                .trim()
                .strip_prefix(';')
                .map(str::trim)
                .and_then(|s| s.strip_prefix("rel="))
                .ok_or(Error::Malformed)?;
            match rel {
                "next" | "\"next\"" if next.is_none() => next = Some(target),
                "prev" | "\"prev\"" | "first" | "\"first\"" | "last" | "\"last\"" => {}
                _ => return Err(Error::Malformed),
            }
            if rest.trim().is_empty() {
                break;
            }
            tail = rest;
        }
    }
    Ok(next)
}
