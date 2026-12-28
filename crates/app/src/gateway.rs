//! The OpenAI-compatible surface only accepts service keys. The administration
//! surface only accepts local human sessions. No shared session fallback.
use crate::{
    api::{ApiError, CredentialKey, actor},
    inference::send_dispatched,
};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use chrono::{DateTime, Utc};
use openemployee_store::{
    CallStatus, Error, Store,
    gateway::{self, NewService, Operation, Request},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

pub(crate) fn routes() -> Router<Store> {
    let routes = Router::new()
        .route("/activity", get(activity))
        .route("/services", get(services).post(create))
        .route("/services/{id}", delete(revoke_service))
        .route("/services/{id}/requests/lookup", post(lookup))
        .route("/services/{id}/keys", post(issue))
        .route("/services/{id}/keys/{key}", delete(revoke_key))
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(chat))
        .route("/v1/embeddings", post(embed))
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .layer(axum::middleware::map_response(
            |mut response: Response| async move {
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                );
                response
            },
        ));
    Router::new().nest("/api/v1/gateway", routes)
}

async fn activity(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(query): Query<gateway::ActivityQuery>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .gateway_activity(&actor(&store, &headers).await?, query)
            .await?,
    ))
}

async fn services(State(store): State<Store>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        json!({"items":store.gateway_services(&actor(&store,&headers).await?).await?}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    request_id: Uuid,
    #[serde(default)]
    include_today: bool,
}

async fn lookup(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(service): Path<Uuid>,
    data: Result<Json<Lookup>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let admin = actor(&store, &headers).await?;
    let Json(input) = data.map_err(|_| ApiError::BadInput("Enter the client request UUID."))?;
    Ok(Json(
        store
            .gateway_request_snapshot(&admin, service, input.request_id, input.include_today)
            .await?,
    ))
}

async fn create(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(body): Json<NewService>,
) -> Result<Json<Value>, ApiError> {
    let id = store
        .create_gateway_service(&actor(&store, &headers).await?, body)
        .await?;
    Ok(Json(json!({"id":id})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Expiry {
    expires_at: DateTime<Utc>,
}
async fn issue(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<Expiry>,
) -> Result<Json<gateway::IssuedKey>, ApiError> {
    Ok(Json(
        store
            .issue_gateway_key(&actor(&store, &headers).await?, id, body.expires_at)
            .await?,
    ))
}
async fn revoke_service(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    store
        .revoke_gateway(&actor(&store, &headers).await?, id, None)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn revoke_key(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((id, key)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    store
        .revoke_gateway(&actor(&store, &headers).await?, id, Some(key))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

enum Failure {
    Request,
    Access,
    Provider,
    Store(Error),
}

impl From<Error> for Failure {
    fn from(value: Error) -> Self {
        Self::Store(value)
    }
}
impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::Access | Self::Store(Error::Denied | Error::NotFound) => (
                StatusCode::UNAUTHORIZED,
                "access_denied",
                "Check the service key and model access.",
            ),
            Self::Request | Self::Store(Error::Invalid(_)) => (
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "Check the request, model and Idempotency-Key UUID.",
            ),
            Self::Store(Error::Conflict(gateway::LIMITED)) => (
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limit_error",
                "The service or company limit has been reached.",
            ),
            Self::Store(Error::Conflict(gateway::DUPLICATE)) => (
                StatusCode::CONFLICT,
                "request_reserved",
                "This request ID was already reserved. It will not be dispatched again.",
            ),
            Self::Store(Error::Conflict(_)) => (
                StatusCode::CONFLICT,
                "unavailable",
                "This call cannot be dispatched.",
            ),
            Self::Provider => (
                StatusCode::BAD_GATEWAY,
                "provider_error",
                "The configured model did not return a usable response.",
            ),
            Self::Store(_) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                "Model gateway unavailable.",
            ),
        };
        (
            status,
            Json(json!({"error":{"message":message,"type":code,"code":code,"param":null}})),
        )
            .into_response()
    }
}

fn unique<'a>(headers: &'a HeaderMap, name: &'static str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn bearer(headers: &HeaderMap) -> Result<&str, Failure> {
    unique(headers, "authorization")
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or(Failure::Access)
}

async fn models(State(store): State<Store>, headers: HeaderMap) -> Result<Json<Value>, Failure> {
    let models = store.gateway_models(bearer(&headers)?).await?;
    Ok(Json(json!({"object":"list","data":models})))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Message {
    role: String,
    #[serde(deserialize_with = "message_text")]
    content: String,
}

// Flatten *within* a single message before checking credentials, reserving
// its byte allowance and building the upstream request. Never drop a part.
fn message_text<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Part {
        r#type: String,
        text: String,
    }
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Content {
        Text(String),
        Parts(Vec<Part>),
    }
    match Content::deserialize(input)? {
        Content::Text(text) => Ok(text),
        Content::Parts(parts)
            if (1..=128).contains(&parts.len())
                && parts
                    .iter()
                    .all(|part| part.r#type == "text" && !part.text.is_empty()) =>
        {
            Ok(parts.into_iter().map(|part| part.text).collect())
        }
        Content::Parts(_) => Err(serde::de::Error::custom("expected 1 to 128 text parts")),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StreamOptions {
    #[serde(default)]
    include_usage: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chat {
    model: String,
    messages: Vec<Message>,
    max_tokens: Option<i32>,
    max_completion_tokens: Option<i32>,
    temperature: Option<f32>,
    top_p: Option<f32>,
    #[serde(default)]
    stream: bool,
    stream_options: Option<StreamOptions>,
    n: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Embeddings {
    model: String,
    input: Value,
    encoding_format: Option<String>,
    dimensions: Option<u32>,
}

struct Outgoing {
    alias: String,
    operation: Operation,
    body: Value,
    max_output: Option<i32>,
    use_completion_limit: bool,
    encode_base64: bool,
}

async fn chat(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    data: Result<Json<Chat>, JsonRejection>,
) -> Result<Response, Failure> {
    let Json(input) = data.map_err(|_| Failure::Request)?;
    if !(1..=128).contains(&input.messages.len())
        || input.messages.iter().any(|m| {
            !matches!(
                m.role.as_str(),
                "system" | "developer" | "user" | "assistant"
            ) || m.content.trim().is_empty()
        })
        || input.temperature.is_some_and(|n| !(0.0..=2.0).contains(&n))
        || input.top_p.is_some_and(|n| !(0.0..=1.0).contains(&n))
        || input.n.is_some_and(|n| n != 1)
        || (input.max_tokens.is_some() && input.max_completion_tokens.is_some())
        || (input.stream_options.is_some() && !input.stream)
    {
        return Err(Failure::Request);
    }
    let mut body = json!({"messages":input.messages,"stream":false});
    if let Some(temp) = input.temperature {
        body["temperature"] = json!(temp);
    }
    if let Some(top_p) = input.top_p {
        body["top_p"] = json!(top_p);
    }
    let result = forward(
        &store,
        &headers,
        &key,
        Outgoing {
            alias: input.model,
            operation: Operation::Chat,
            body,
            max_output: input.max_tokens.or(input.max_completion_tokens),
            use_completion_limit: input.max_completion_tokens.is_some(),
            encode_base64: false,
        },
    )
    .await?;
    if input.stream {
        Ok(stream(
            result,
            input.stream_options.is_some_and(|s| s.include_usage),
        ))
    } else {
        Ok(Json(result).into_response())
    }
}

async fn embed(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    data: Result<Json<Embeddings>, JsonRejection>,
) -> Result<Json<Value>, Failure> {
    let Json(input) = data.map_err(|_| Failure::Request)?;
    let text = |s: &Value| s.as_str().is_some_and(|t| !t.trim().is_empty());
    if !(text(&input.input)
        || input
            .input
            .as_array()
            .is_some_and(|arr| (1..=64).contains(&arr.len()) && arr.iter().all(text)))
        || input.dimensions.is_some_and(|d| !(1..=16384).contains(&d))
        || !matches!(
            input.encoding_format.as_deref(),
            None | Some("float" | "base64")
        )
    {
        return Err(Failure::Request);
    }
    let mut body = json!({"input":input.input,"encoding_format":"float"});
    if let Some(n) = input.dimensions {
        body["dimensions"] = json!(n);
    }
    forward(
        &store,
        &headers,
        &key,
        Outgoing {
            alias: input.model,
            operation: Operation::Embeddings,
            body,
            max_output: None,
            use_completion_limit: false,
            encode_base64: input.encoding_format.as_deref() == Some("base64"),
        },
    )
    .await
    .map(Json)
}

async fn forward(
    store: &Store,
    headers: &HeaderMap,
    key: &CredentialKey,
    mut call: Outgoing,
) -> Result<Value, Failure> {
    let token = bearer(headers)?;
    let request_id = unique(headers, "idempotency-key")
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or(Failure::Request)?;
    if crate::execute::contains_credential(&call.body, token) {
        return Err(Failure::Request);
    }
    let upstream = store
        .reserve_gateway(
            token,
            Request {
                request_id,
                alias: call.alias.clone(),
                operation: call.operation,
                input_bytes: serde_json::to_vec(&call.body)
                    .map_err(|_| Failure::Request)?
                    .len(),
                max_output_tokens: call.max_output,
            },
        )
        .await?;
    let model = &upstream.model;
    let secret = model
        .credential(key.0.as_deref())
        .map_err(|_| Failure::Provider)?;
    let credential = secret.as_deref().map(String::as_str);
    call.body["model"] = json!(model.profile.model);
    if call.operation == Operation::Chat {
        let name = if call.use_completion_limit {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        call.body[name] = json!(upstream.max_output_tokens);
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(90))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| Failure::Provider)?;
    let mut request = client
        .post(openemployee_store::checked_endpoint(
            &model.profile.endpoint,
        )?)
        .json(&call.body);
    if let Some(secret) = credential {
        request = request.bearer_auth(secret);
    }
    // A client disconnect must not cancel settlement after dispatch. The
    // journal and permission checks still run before the task can outlive
    // the HTTP handler; only the handler can release the result.
    let meter = store.start_model_call(model.id, upstream.origin()).await?;
    let account = store.clone();
    let token = zeroize::Zeroizing::new(token.to_owned());
    let result = tokio::spawn(async move {
        send_dispatched(
            &account,
            meter,
            request,
            8 * 1024 * 1024,
            secret.as_deref().map(String::as_str),
            |status, body, _| {
                if !status.is_some_and(|s| s.is_success()) {
                    return (CallStatus::Unavailable, None);
                }
                let response = body
                    .filter(|b| !crate::execute::contains_credential(b, &token))
                    .and_then(|b| decode(&call, request_id, b));
                if response.is_some() {
                    (CallStatus::Success, response)
                } else {
                    (CallStatus::Invalid, None)
                }
            },
        )
        .await
    })
    .await
    .map_err(|_| Failure::Provider)??
    .ok_or(Failure::Provider)?;
    store.check_gateway_result(&upstream).await?;
    Ok(result)
}

// Rebuild the wire envelope. Never relay arbitrary provider fields, internal
// model names, response headers or tool requests to another application.
fn decode(call: &Outgoing, request_id: Uuid, body: Value) -> Option<Value> {
    // A provider can return an error alongside partial output even on HTTP 200.
    if !body["error"].is_null() {
        return None;
    }
    let mut result = match call.operation {
        Operation::Chat => {
            let [choice] = body["choices"].as_array()?.as_slice() else {
                return None;
            };
            let message = &choice["message"];
            if body["object"] == "chat.completion.chunk"
                || !choice["delta"].is_null()
                || choice.get("index").is_some_and(|i| i.as_u64() != Some(0))
                || !message["refusal"].is_null()
                || message.get("tool_calls").is_some_and(|v| {
                    !v.is_null() && v.as_array().is_none_or(|calls| !calls.is_empty())
                })
                || !message["function_call"].is_null()
                || message.get("role").is_some_and(|x| x != "assistant")
            {
                return None;
            }
            let content = message["content"].as_str()?;
            let finish = choice
                .get("finish_reason")
                .map_or(Some("stop"), Value::as_str)?;
            if !matches!(finish, "length" | "stop") {
                return None;
            }
            json!({"id":format!("chatcmpl-{request_id}"),"object":"chat.completion","created":Utc::now().timestamp(),
                "model":call.alias,"choices":[{"index":0,"finish_reason":finish,"message":{"role":"assistant","content":content}}]})
        }
        Operation::Embeddings => {
            use base64::{Engine, engine::general_purpose::STANDARD};
            let expected = call.body["input"].as_array().map_or(1, Vec::len);
            let records = body["data"].as_array()?;
            if records.len() != expected {
                return None;
            }
            let mut dimensions = call.body["dimensions"].as_u64().map(|n| n as usize);
            let mut values = vec![Value::Null; expected];
            for record in records {
                let index = usize::try_from(record["index"].as_u64()?).ok()?;
                let slot = values.get_mut(index)?;
                let vector = record["embedding"].as_array()?;
                if !slot.is_null()
                    || !(1..=16384).contains(&vector.len())
                    || *dimensions.get_or_insert(vector.len()) != vector.len()
                {
                    return None;
                }
                let floats = vector
                    .iter()
                    .map(|v| v.as_f64().map(|n| n as f32).filter(|n| n.is_finite()))
                    .collect::<Option<Vec<_>>>()?;
                let embedding = if call.encode_base64 {
                    json!(
                        STANDARD.encode(
                            floats
                                .into_iter()
                                .flat_map(f32::to_le_bytes)
                                .collect::<Vec<_>>()
                        )
                    )
                } else {
                    json!(floats)
                };
                *slot = json!({"index":index,"object":"embedding","embedding":embedding});
            }
            json!({"object":"list","model":call.alias,"data":values})
        }
    };
    if let Some(usage) = crate::inference::tokens(&body).filter(|usage| usage.valid()) {
        let mut counts = json!({
            "prompt_tokens": usage.input,
            "completion_tokens": usage.output,
            "total_tokens": usage.input + usage.output
        });
        if call.operation == Operation::Chat {
            if let Some(cached) = usage.cached {
                counts["prompt_tokens_details"] = json!({"cached_tokens": cached});
            }
            if let Some(reasoning) = usage.reasoning {
                counts["completion_tokens_details"] = json!({"reasoning_tokens": reasoning});
            }
        }
        result["usage"] = counts;
    }
    Some(result)
}

// Buffer provider output through validation and the final authorization check
// before producing any client-visible event.
fn stream(result: Value, include_usage: bool) -> Response {
    let mut frame = json!({"id":result["id"],"object":"chat.completion.chunk","created":result["created"],"model":result["model"]});
    if include_usage {
        frame["usage"] = Value::Null;
    }
    let mut text = String::new();
    for (delta, finish) in [
        (json!({"role":"assistant","content":""}), Value::Null),
        (
            json!({"content":result["choices"][0]["message"]["content"]}),
            Value::Null,
        ),
        (json!({}), result["choices"][0]["finish_reason"].clone()),
    ] {
        frame["choices"] = json!([{"index":0,"delta":delta,"finish_reason":finish}]);
        text.push_str(&format!("data: {frame}\n\n"));
    }
    if include_usage && result.get("usage").is_some() {
        frame["choices"] = json!([]);
        frame["usage"] = result["usage"].clone();
        text.push_str(&format!("data: {frame}\n\n"));
    }
    text.push_str("data: [DONE]\n\n");
    (
        [(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")],
        text,
    )
        .into_response()
}
