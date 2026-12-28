use chrono::{DateTime, Utc};
use reqwest::{Response, StatusCode, header::RETRY_AFTER};

pub(super) struct Receipt {
    pub class: &'static str,
    pub retry_seconds: i32,
}

impl Receipt {
    pub fn accepted(&self) -> bool {
        self.class == "accepted"
    }
}

fn retry_delay(response: &Response) -> i32 {
    let Some(value) = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|s| s.to_str().ok())
    else {
        return 0;
    };
    if let Ok(seconds) = value.parse::<u64>() {
        return seconds.min(3600) as i32;
    }
    DateTime::parse_from_rfc2822(value).map_or(0, |when| {
        (when.to_utc() - Utc::now()).num_seconds().clamp(0, 3600) as i32
    })
}

// Response data stays inside the adapter. Keep only the outcome class and
// a bounded delay, never provider messages, headers or addresses.
pub(super) async fn read(result: reqwest::Result<Response>, hec: bool) -> Receipt {
    let plain = |class| Receipt {
        class,
        retry_seconds: 0,
    };
    let Ok(mut response) = result else {
        return plain("unconfirmed");
    };
    let status = response.status();
    if !status.is_success() {
        let class = match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "access_denied",
            StatusCode::TOO_MANY_REQUESTS => "throttled",
            _ if status.is_server_error() => "unavailable",
            _ => "rejected",
        };
        return Receipt {
            class,
            retry_seconds: if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                retry_delay(&response)
            } else {
                0
            },
        };
    }
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            // Generic receivers do not require JSON, but their HTTP reply
            // must finish. Discard each chunk under the client timeout.
            Ok(Some(_)) if !hec => continue,
            Ok(None) if !hec => return plain("accepted"),
            Ok(Some(chunk)) if chunk.len() <= 4096 - bytes.len() => bytes.extend_from_slice(&chunk),
            Ok(None) => break,
            Ok(Some(_)) => return plain("invalid_receipt"),
            Err(_) => return plain("unconfirmed"),
        }
    }
    #[derive(serde::Deserialize)]
    struct Hec {
        code: i64,
    }
    match serde_json::from_slice::<Hec>(&bytes) {
        Ok(Hec { code: 0 }) => plain("accepted"),
        Ok(_) => plain("rejected"),
        Err(_) => plain("invalid_receipt"),
    }
}
