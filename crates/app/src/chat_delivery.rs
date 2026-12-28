//! An audience check may be repeated before dispatch. Once a message is
//! journaled, only an intact receipt can confirm it; never retry the post.
use crate::{execute, unique_json::Unique};
use openemployee_store::ChatDeferral::{self, Blocked, RetryAfter};
use reqwest::{RequestBuilder, StatusCode, header};
use serde_json::Value;

fn retry(headers: &header::HeaderMap) -> ChatDeferral {
    let mut values = headers.get_all(header::RETRY_AFTER).iter();
    let Some(raw) = values.next() else {
        return RetryAfter(30);
    };
    // Do not choose the shorter of conflicting instructions or retry
    // prematurely when the provider supplies an unrepresentable delay.
    if values.next().is_some() {
        return Blocked;
    }
    let Ok(value) = raw.to_str() else {
        return Blocked;
    };
    let seconds = if value.bytes().all(|b| b.is_ascii_digit()) {
        value.parse::<u32>().ok()
    } else {
        chrono::DateTime::parse_from_rfc2822(value)
            .ok()
            .and_then(|date| {
                (date.to_utc() - chrono::Utc::now())
                    .num_seconds()
                    .saturating_add(1)
                    .max(0)
                    .try_into()
                    .ok()
            })
    };
    seconds.map_or(Blocked, |n| RetryAfter(n.max(30)))
}

pub(crate) async fn response(
    request: RequestBuilder,
    expected: StatusCode,
    limit: usize,
    secret: &str,
) -> Result<Value, ChatDeferral> {
    let res = request
        .bearer_auth(secret)
        .header(header::CACHE_CONTROL, "no-cache")
        .send()
        .await
        .map_err(|_| RetryAfter(30))?;
    let status = res.status();
    if status != expected {
        return Err(
            if status == StatusCode::TOO_MANY_REQUESTS
                || status == StatusCode::REQUEST_TIMEOUT
                || status.is_server_error()
            {
                retry(res.headers())
            } else {
                Blocked
            },
        );
    }
    if res.headers().contains_key(header::CONTENT_RANGE) {
        return Err(Blocked);
    }
    let hint = retry(res.headers());
    let bytes = execute::read_body(res, limit)
        .await
        .map_err(|_| RetryAfter(30))?
        .ok_or(Blocked)?;
    let Unique(value) = serde_json::from_slice(&bytes).map_err(|_| Blocked)?;
    if !value.is_object() || execute::contains_credential(&value, secret) {
        return Err(Blocked);
    }
    if value["ok"] == false
        && matches!(
            value["error"].as_str(),
            Some(
                "ratelimited"
                    | "rate_limited"
                    | "internal_error"
                    | "request_timeout"
                    | "service_unavailable"
            )
        )
    {
        return Err(hint);
    }
    if ["error", "errors", "@odata.nextLink"]
        .iter()
        .any(|name| value.get(name).is_some())
    {
        return Err(Blocked);
    }
    Ok(value)
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
pub(crate) mod tests;
