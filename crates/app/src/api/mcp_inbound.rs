//! Stateless Streamable HTTP. Discovery and calls require the same current
//! bearer session; the public result is an allowlist, never a task dump.
use super::{ApiError, actor};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use openemployee_store::{Human, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RpcRequest {
    jsonrpc: String,
    #[serde(default)]
    id: Value,
    method: String,
    #[serde(default)]
    params: Value,
}

pub(crate) fn routes() -> Router<Store> {
    Router::new().route("/mcp", post(call).layer(DefaultBodyLimit::max(32 * 1024)))
}

const PROTOCOL: &str = "2025-11-25";
const TOOLS: [(&str, &str, &str); 3] = [
    (
        "openemployee.task.status",
        "task_id",
        "Read the current task status and revision.",
    ),
    (
        "openemployee.task.evidence",
        "task_id",
        "Check authorized receipt IDs and verification results.",
    ),
    (
        "openemployee.swarm.snapshot",
        "run_id",
        "Inspect run status, children, and evidence hashes.",
    ),
];

async fn call(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    // Native clients use bearer credentials. Reject browser-originated requests.
    if headers.contains_key(header::ORIGIN) {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    let human = actor(&store, &headers).await?;
    if headers
        .get("mcp-protocol-version")
        .is_some_and(|v| v != PROTOCOL)
    {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    }
    let notification = body.get("id").is_none();
    let Ok(req) = serde_json::from_value::<RpcRequest>(body) else {
        return Ok(error(Value::Null, -32600, "Invalid request"));
    };
    let id = req.id;
    if req.jsonrpc != "2.0" {
        return Ok(error(Value::Null, -32600, "Invalid request"));
    }
    if notification && req.method.starts_with("notifications/") {
        return Ok(StatusCode::ACCEPTED.into_response());
    }
    if !(id.is_i64() || id.is_u64() || id.as_str().is_some_and(|s| s.len() <= 256)) {
        return Ok(error(Value::Null, -32600, "Invalid request ID"));
    }
    let result = match req.method.as_str() {
        "initialize" => json!({
            "protocolVersion": PROTOCOL, "capabilities": {"tools":{"listChanged":false}},
            "serverInfo":{"name":"OpenEmployee","version":env!("CARGO_PKG_VERSION")}
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools":TOOLS.map(|(name,key,description)| json!({
            "name":name, "description":description,
            "annotations":{"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false},
            "inputSchema":{"type":"object","required":[key],
                "properties":{(key):{"type":"string","format":"uuid"}},"additionalProperties":false}
        }))}),
        "tools/call" => {
            let Some((name, key, _)) = TOOLS
                .iter()
                .find(|(name, _, _)| req.params["name"] == *name)
            else {
                return Ok(error(id, -32602, "Unknown read-only tool"));
            };
            let Some(resource) = req.params["arguments"]
                .as_object()
                .filter(|args| args.len() == 1)
                .and_then(|a| a.get(*key))
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                return Ok(error(id, -32602, "Expected one resource UUID"));
            };
            match read(&store, &human, name, resource).await {
                Ok(value) => json!({"content":[{"type":"text","text":value.to_string()}],
                    "structuredContent":value,"isError":false}),
                Err(openemployee_store::Error::NotFound | openemployee_store::Error::Denied) => {
                    json!({"content":[{"type":"text","text":"Resource unavailable"}],"isError":true})
                }
                Err(_) => {
                    json!({"content":[{"type":"text","text":"The read could not be completed. Try again later."}],"isError":true})
                }
            }
        }
        _ => return Ok(error(id, -32601, "Method not available")),
    };
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({"jsonrpc":"2.0","id":id,"result":result})),
    )
        .into_response())
}

async fn read(
    store: &Store,
    human: &Human,
    name: &str,
    id: Uuid,
) -> Result<Value, openemployee_store::Error> {
    if name == "openemployee.swarm.snapshot" {
        let snapshot = store.swarm_snapshot(human, id).await?;
        let children:Vec<_> = snapshot.children.iter().map(|c| json!({
            "id":c.id,"node_id":c.node_id,"state":c.state,"started_at":c.started_at,"finished_at":c.finished_at
        })).collect();
        let evidence: Vec<_> = snapshot
            .evidence
            .iter()
            .filter(|e| e.digest.len() == 64 && e.digest.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(|e| json!({"id":e.id,"node_id":e.node_id,"digest":e.digest,"verified":e.verified}))
            .collect();
        return Ok(json!({"run":snapshot.run,"children":children,"evidence":evidence}));
    }
    let detail = store.detail(human, id).await?;
    let mut out =
        json!({"task_id":detail.task.id,"revision":detail.task.revision,"state":detail.task.state});
    if name == "openemployee.task.evidence" {
        let receipts: Vec<_> = detail
            .receipts
            .iter()
            .map(|r| {
                json!({
                    "attempt_id":r.attempt_id,"recorded_at":r.recorded_at,"verified":r.verified
                })
            })
            .collect();
        out["receipts"] = json!(receipts);
    }
    Ok(out)
}

fn error(id: Value, code: i32, message: &str) -> Response {
    Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})).into_response()
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;
