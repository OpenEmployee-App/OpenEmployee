//! One interview round has one spend reservation and one request deadline.
use super::*;
use reqwest::StatusCode;
use std::error::Error as StdError;

// A refusal while opening a direct TCP connection precedes the HTTP request.
// Resets, deadlines and provider responses cannot establish that boundary.
fn refused(error: &(dyn StdError + 'static)) -> bool {
    let Some(request) = error.downcast_ref::<reqwest::Error>() else {
        return false;
    };
    if !request.is_connect() || request.is_timeout() {
        return false;
    }
    let mut source = request.source();
    while let Some(cause) = source {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            return io.kind() == std::io::ErrorKind::ConnectionRefused
                && io.raw_os_error().is_some();
        }
        source = cause.source();
    }
    false
}

pub(super) fn client(endpoint: &reqwest::Url, deadline: Duration) -> reqwest::ClientBuilder {
    let policy = reqwest::retry::for_host(endpoint.host_str().unwrap_or_default().to_owned())
        .max_retries_per_request(1)
        .classify_fn(|result| {
            if result.status().is_none() && result.error().is_some_and(refused) {
                result.retryable()
            } else {
                result.success()
            }
        });
    reqwest::Client::builder()
        .no_proxy()
        .timeout(deadline)
        .connect_timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .retry(policy)
}

// Classify only the status and the options actually sent. A 422 can follow
// generation; never turn provider prose into proof of refusal or a retry.
pub(super) fn failure(
    status: Option<StatusCode>,
    request: &RoundRequest,
) -> Option<(CallStatus, ApiError)> {
    if status.is_some_and(|s| s.is_success()) {
        return None;
    }
    if status.is_none_or(|s| {
        s.is_server_error()
            || matches!(
                s,
                StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT
            )
    }) {
        return Some((
            CallStatus::Unavailable,
            ApiError::Interview(
                "interview_unavailable",
                "The model is unavailable or took too long. Try later or choose another approved model.",
            ),
        ));
    }
    let message = match status {
        Some(StatusCode::UNPROCESSABLE_ENTITY) => match request.retry_guidance {
            Some(RetryGuidance::ShortDraftSchema) => {
                "The service rejected the guided role draft (HTTP 422). Your interview is saved. Review the draft format or choose another approved model."
            }
            Some(RetryGuidance::InterviewSchema) => {
                "The service rejected the guided questions (HTTP 422). Your interview is saved. Review the question format or choose another approved model."
            }
            _ if request.direct_reply() => {
                "The service rejected the direct answer request (HTTP 422). Your interview is saved. Turn off direct answers or choose another approved model."
            }
            _ => {
                "The service rejected the interview request (HTTP 422). Your interview is saved. Check the model settings or choose another approved model."
            }
        },
        Some(StatusCode::BAD_REQUEST) if request.direct_reply() => {
            "The model rejected this request. It may not support direct answers. Your interview is saved. Turn off direct answers or choose another approved model."
        }
        _ => {
            "The model service rejected this request. Choose another approved model or ask your administrator to check the settings."
        }
    };
    Some((
        CallStatus::Rejected,
        ApiError::Interview("interview_rejected", message),
    ))
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-platform"),
    any(
        not(feature = "ci-test-rest-knowledge"),
        feature = "ci-test-rest-workflows"
    )
))]
mod tests;
