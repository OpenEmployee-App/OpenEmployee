//! Only the approved provider's complete, bounded response can be evidence.
use super::{
    EVIDENCE_LIMIT, Effect, ProviderResult, Response, Url, Value, jobs::unique_record, json,
};
use reqwest::{StatusCode, header::CONTENT_RANGE};

pub(super) async fn read(
    response: Result<Response, reqwest::Error>,
    provider: &str,
    effect: &Effect,
    credential: Option<&str>,
) -> ProviderResult {
    let Ok(response) = response else {
        return ProviderResult::SearchUnavailable;
    };
    match response.status() {
        StatusCode::TOO_MANY_REQUESTS => return ProviderResult::SearchRateLimited,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return ProviderResult::SearchDenied,
        StatusCode::OK if !response.headers().contains_key(CONTENT_RANGE) => {}
        status if status.is_success() => return ProviderResult::SearchIncomplete,
        _ => return ProviderResult::SearchUnavailable,
    }
    let evidence = unique_record(response, 512_000, credential)
        .await
        .and_then(|body| project(&body, provider, effect));
    match evidence {
        Some(evidence)
            if openemployee_domain::canonical_json(&evidence).len() <= EVIDENCE_LIMIT =>
        {
            ProviderResult::Verified { evidence }
        }
        _ => ProviderResult::SearchIncomplete,
    }
}

fn project(body: &Value, provider: &str, effect: &Effect) -> Option<Value> {
    let query = effect.arguments.get("query")?.as_str()?;
    let managed = provider == "brave.search";
    let page = if managed { body.get("web")? } else { body };
    if let Some(echo) = body.get("query") {
        let original = if managed { echo.get("original")? } else { echo };
        if original.as_str()? != query {
            return None;
        }
    }
    // A responding proxy may return HTTP 200 even when its engines failed.
    // Do not expose engine names, error strings or query echoes in a receipt.
    if body["type"] == "ErrorResponse"
        || body.get("unresponsive_engines").is_some_and(|v| !empty(v))
        || [body, page].iter().any(|object| {
            object.get("error").is_some_and(|v| !v.is_null())
                || object.get("errors").is_some_and(|v| !empty(v))
                || ["partial", "truncated"]
                    .iter()
                    .any(|key| object.get(key).is_some_and(|v| v != false))
        })
    {
        return None;
    }
    let results = page.get("results")?.as_array()?;
    if results.is_empty()
        && (body
            .get("number_of_results")
            .is_some_and(|v| v.as_u64() != Some(0))
            || body
                .pointer("/query/more_results_available")
                .is_some_and(|v| v != false))
    {
        return None;
    }
    let excerpt = if managed { "description" } else { "content" };
    let mut normalized = Vec::new();
    let mut filtered = 0;
    for hit in results.iter().take(8) {
        let address = hit["url"].as_str()?;
        if address.chars().any(char::is_control) {
            return None;
        }
        let url = Url::parse(address).ok()?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.as_str().len() > 4096
        {
            filtered += 1;
            continue;
        }
        let title = hit["title"].as_str()?.trim();
        if title.is_empty() || title.contains('\0') {
            return None;
        }
        let description = match &hit[excerpt] {
            Value::Null => "",
            Value::String(value) if value.contains('\0') => return None,
            value => value.as_str()?,
        };
        normalized.push(json!({
            "url":url.as_str(), "title":title.chars().take(256).collect::<String>(),
            "excerpt":description.chars().take(600).collect::<String>()
        }));
    }
    if normalized.is_empty() && !results.is_empty() {
        return None;
    }
    Some(
        json!({"provider":provider, "connection":effect.target.connection,
        "results":normalized, "filtered":filtered, "returned":results.len()}),
    )
}

fn empty(value: &Value) -> bool {
    value.as_array().is_some_and(Vec::is_empty)
}
