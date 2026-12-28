//! A reviewed Data Center assignment uses a directory key, never a username.
use crate::checked_endpoint;

pub const KEY_PREFIX: &str = "jira-key:";

pub fn actor(key: &str) -> Option<String> {
    ((1..=128).contains(&key.len())
        && !matches!(key, "." | "..")
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.@-".contains(&b)))
    .then(|| format!("{KEY_PREFIX}{key}"))
}

pub(crate) fn keyed(value: &str) -> bool {
    value.strip_prefix(KEY_PREFIX).and_then(actor).is_some()
}

pub(crate) fn site(endpoint: &str) -> Option<String> {
    let url = checked_endpoint(endpoint).ok()?;
    let host = url.host_str()?.trim_end_matches('.');
    if ["atlassian.net", "atlassian.com"]
        .iter()
        .any(|&cloud| host == cloud || host.strip_suffix(cloud).is_some_and(|v| v.ends_with('.')))
    {
        return None;
    }
    let context = match url.path() {
        "/" => "",
        "/jira" | "/jira/" => "/jira",
        _ => return None,
    };
    let base = format!("{}{context}", url.origin().ascii_serialization());
    (endpoint.strip_suffix('/').unwrap_or(endpoint) == base).then_some(base)
}
