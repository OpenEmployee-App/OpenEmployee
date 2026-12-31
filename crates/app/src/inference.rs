use openemployee_store::{CallOrigin, CallStatus, Error, ModelMeter, Store, TokenUsage};
use reqwest::{RequestBuilder, StatusCode};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, PartialEq)]
pub(crate) enum ReplyError {
    Truncated,
    ToolRequest,
    Invalid,
}

// Local adapters may omit the finish reason, but an explicit interruption
// overrides even a syntactically complete JSON object.
pub(crate) fn completed_message(body: &Value, tool_probe: bool) -> Result<&Value, ReplyError> {
    use ReplyError::*;
    let [choice] = body["choices"].as_array().ok_or(Invalid)?.as_slice() else {
        return Err(Invalid);
    };
    let message = &choice["message"];
    if !body["error"].is_null()
        || choice.get("index").is_some_and(|i| i.as_u64() != Some(0))
        || message.get("role").is_some_and(|r| r != "assistant")
        || !message["refusal"].is_null()
    {
        return Err(Invalid);
    }
    match choice.get("finish_reason") {
        Some(reason) if reason == "length" => return Err(Truncated),
        Some(reason) if reason == "tool_calls" && tool_probe => (),
        Some(reason) if reason == "tool_calls" || reason == "function_call" => {
            return Err(ToolRequest);
        }
        Some(reason) if reason != "stop" => return Err(Invalid),
        _ => (),
    }
    if !message["function_call"].is_null()
        || (!tool_probe
            && message.get("tool_calls").is_some_and(|v| {
                !v.is_null() && v.as_array().is_none_or(|calls| !calls.is_empty())
            }))
    {
        return Err(ToolRequest);
    }
    if !message.is_object() {
        return Err(Invalid);
    }
    Ok(message)
}

pub(crate) fn reply_text(body: &Value) -> Result<&str, ReplyError> {
    let message = completed_message(body, false)?;
    if !message["tool_calls"].is_null() {
        return Err(ReplyError::ToolRequest);
    }
    message["content"].as_str().ok_or(ReplyError::Invalid)
}

#[test]
fn a_direct_reply_requires_one_finished_assistant_message() {
    use serde_json::json;
    let bare = json!({"message":{"content":"{}"}});
    let complete = json!({"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"{}","refusal":null}});
    for choice in [&bare, &complete] {
        assert_eq!(reply_text(&json!({"choices":[choice]})), Ok("{}"));
    }
    for invalid in [
        json!({"choices":[bare, complete]}),
        json!({"choices":[bare],"error":{"message":"failed"}}),
        json!({"choices":[{"message":{"role":"user","content":"{}"}}]}),
        json!({"choices":[{"message":{"refusal":"unable","content":"{}"}}]}),
        json!({"choices":[{"message":{"content":"{}","function_call":{}}}]}),
        json!({"choices":[{"message":{"content":"{}","tool_calls":[{}]}}]}),
        json!({"choices":[{"index":1,"message":{"content":"{}"}}]}),
    ] {
        assert!(reply_text(&invalid).is_err());
    }
    for reason in [
        json!(null),
        json!("length"),
        json!("content_filter"),
        json!("tool_calls"),
        json!("cancelled"),
    ] {
        let mut choice = complete.clone();
        choice["finish_reason"] = reason;
        assert!(reply_text(&json!({"choices":[choice]})).is_err());
    }
}

// Some chat providers wrap a JSON object in a Markdown block even in JSON
// mode. Accept one complete object, never search prose for a usable fragment.
pub(crate) fn proposal_object<T: serde::de::DeserializeOwned>(text: &str) -> Option<T> {
    let text = text.trim();
    let json = if text.starts_with("```") {
        let (lang, body) = text.split_once('\n')?;
        if lang.trim_end_matches('\r') != "```json" {
            return None;
        }
        body.strip_suffix("\n```")?.trim()
    } else {
        text
    };
    if !json.starts_with('{') {
        return None;
    }
    serde_json::from_str(json).ok()
}

#[test]
fn structured_proposals_require_one_object_and_no_commentary() {
    for raw in ["{}", "```json\n{}\n```", "  ```json\r\n{}\r\n```\r\n"] {
        assert_eq!(proposal_object::<Value>(raw), Some(serde_json::json!({})));
    }
    for raw in [
        "[]",
        "{} {}",
        "```json\n{}\n```\nextra",
        "prefix\n```json\n{}\n```",
        "```json\n{}\n```\n```json\n{}\n```",
        "```json\n{}",
        "```js\n{}\n```",
    ] {
        assert!(proposal_object::<Value>(raw).is_none(), "{raw}");
    }
}

pub struct Meter<'a> {
    pub store: &'a Store,
    pub profile: Uuid,
    pub origin: CallOrigin,
}

pub(crate) enum MeterFailure {
    BeforeDispatch(Error),
    AfterDispatch(Error),
    WindowClosed,
}

#[derive(Clone, Copy)]
pub(crate) struct CallWindow {
    pub timeout: std::time::Duration,
    pub until: tokio::time::Instant,
}

impl CallWindow {
    fn remaining(self) -> Option<std::time::Duration> {
        let left = self
            .until
            .saturating_duration_since(tokio::time::Instant::now());
        (!left.is_zero()).then_some(left.min(self.timeout))
    }
}

// Only read transport metadata and the response envelope. Never inspect
// generated text for a purported price or token count.
fn nanos(cost: f64) -> Option<i64> {
    (0.0..=10_000.0)
        .contains(&cost)
        .then(|| (cost * 1e9).round() as i64)
}

pub(crate) fn tokens(body: &Value) -> Option<TokenUsage> {
    let usage = &body["usage"];
    let input = usage
        .get("prompt_tokens")
        .or_else(|| usage.get("input_tokens"))?
        .as_i64()?;
    let output = usage
        .get("completion_tokens")
        .or_else(|| usage.get("output_tokens"))
        .and_then(Value::as_i64)
        .or_else(|| {
            // Input-only embedding/reranking envelopes omit completion tokens.
            let input_only = body
                .pointer("/data/0/embedding")
                .is_some_and(Value::is_array)
                || body
                    .pointer("/results/0/relevance_score")
                    .is_some_and(Value::is_number);
            (input_only && usage.get("total_tokens")?.as_i64()? == input).then_some(0)
        })?;
    if usage
        .get("total_tokens")
        .is_some_and(|n| !n.is_null() && n.as_i64() != input.checked_add(output))
    {
        return None;
    }
    let cached = usage
        .pointer("/prompt_tokens_details/cached_tokens")
        .or_else(|| usage.pointer("/input_tokens_details/cached_tokens"))
        .and_then(Value::as_i64);
    let reasoning = usage
        .pointer("/completion_tokens_details/reasoning_tokens")
        .or_else(|| usage.pointer("/output_tokens_details/reasoning_tokens"))
        .and_then(Value::as_i64);
    Some(TokenUsage {
        input,
        output,
        cached,
        reasoning,
    })
}

fn cost(body: &Value) -> Option<i64> {
    let value = body.pointer("/usage/cost")?;
    value
        .get("total_cost")
        .unwrap_or(value)
        .as_f64()
        .and_then(nanos)
}

// Reserve the serialized input plus prompt framing and the requested
// completion before dispatch. Unbounded and streaming bodies have no quote.
fn token_reservation(request: &RequestBuilder) -> Option<u64> {
    let built = request.try_clone()?.build().ok()?;
    let bytes = built.body()?.as_bytes()?;
    let payload: Value = serde_json::from_slice(bytes).ok()?;
    let output = if payload.get("messages").is_some() {
        payload
            .get("max_completion_tokens")
            .or_else(|| payload.get("max_tokens"))?
            .as_u64()?
    } else if payload.get("input").is_some() || payload.get("documents").is_some() {
        0
    } else {
        return None;
    };
    let input = u64::try_from(bytes.len()).ok()?;
    input.checked_add(512)?.checked_add(output)
}

impl Meter<'_> {
    pub async fn send<T>(
        self,
        request: RequestBuilder,
        limit: usize,
        credential: Option<&str>,
        decode: impl FnOnce(Option<StatusCode>, Option<Value>) -> (CallStatus, T),
    ) -> Result<T, Error> {
        self.send_timed(request, limit, credential, None, |status, body, _| {
            decode(status, body)
        })
        .await
        .map_err(|failure| match failure {
            MeterFailure::BeforeDispatch(error) | MeterFailure::AfterDispatch(error) => error,
            MeterFailure::WindowClosed => Error::Conflict("model request window closed"),
        })
    }

    pub(crate) async fn send_timed<T>(
        self,
        request: RequestBuilder,
        limit: usize,
        credential: Option<&str>,
        window: Option<CallWindow>,
        decode: impl FnOnce(Option<StatusCode>, Option<Value>, bool) -> (CallStatus, T),
    ) -> Result<T, MeterFailure> {
        if window.is_some_and(|w| w.remaining().is_none()) {
            return Err(MeterFailure::WindowClosed);
        }
        let ceiling = match self.origin {
            CallOrigin::Task(_) | CallOrigin::Document(_) | CallOrigin::Vision(_) => {
                token_reservation(&request)
            }
            _ => None,
        };
        let meter = self
            .store
            .start_bounded_model_call(self.profile, self.origin, ceiling)
            .await
            .map_err(MeterFailure::BeforeDispatch)?;
        // Admission may have waited on another transaction. Never start a
        // request after its cutoff or give it back time spent waiting.
        let request = if let Some(window) = window {
            let Some(left) = window.remaining() else {
                self.store
                    .finish_model_call(
                        meter,
                        CallStatus::Rejected,
                        Some(TokenUsage {
                            input: 0,
                            output: 0,
                            cached: None,
                            reasoning: None,
                        }),
                        Some(0),
                    )
                    .await
                    .map_err(MeterFailure::AfterDispatch)?;
                return Err(MeterFailure::WindowClosed);
            };
            request.timeout(left)
        } else {
            request
        };
        send_dispatched(self.store, meter, request, limit, credential, decode)
            .await
            .map_err(MeterFailure::AfterDispatch)
    }
}

pub(crate) async fn send_dispatched<T>(
    store: &Store,
    meter: ModelMeter,
    request: RequestBuilder,
    limit: usize,
    credential: Option<&str>,
    decode: impl FnOnce(Option<StatusCode>, Option<Value>, bool) -> (CallStatus, T),
) -> Result<T, Error> {
    let (status, reported, response) = match request.send().await {
        Ok(response) => {
            let reported = response
                .headers()
                .get("x-litellm-response-cost")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<f64>().ok())
                .and_then(nanos);
            let status = response.status();
            // No inference request asks for a range. Even valid JSON in
            // a partial representation cannot establish output or usage.
            let body = if status == StatusCode::PARTIAL_CONTENT
                || response
                    .headers()
                    .contains_key(reqwest::header::CONTENT_RANGE)
            {
                Ok(None)
            } else {
                crate::execute::read_json(response, limit, credential).await
            };
            (Some(status), reported, body)
        }
        Err(error) => (None, None, Err(error)),
    };
    let timed_out = response.as_ref().is_err_and(|error| error.is_timeout());
    let body = response.ok().flatten();
    let usage = body.as_ref().and_then(tokens);
    let reported = reported.or_else(|| body.as_ref().and_then(cost));
    let (outcome, result) = decode(status, body, timed_out);
    store
        .finish_model_call(meter, outcome, usage, reported)
        .await?;
    Ok(result)
}
