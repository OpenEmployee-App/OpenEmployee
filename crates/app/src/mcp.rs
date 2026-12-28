use openemployee_domain::{Effect, integrations::McpTool};
use reqwest::{Client, RequestBuilder, Response, Url, header::HeaderValue};
use serde_json::{Value, json};
use uuid::Uuid;

pub enum Exchange {
    NotCalled,
    PossibleCall(Option<Value>),
}

pub async fn exchange<F: Future<Output = bool>>(
    client: &Client,
    endpoint: Url,
    tool: &McpTool,
    effect: &Effect,
    attempt: Uuid,
    token: Option<&str>,
    authorized: impl Fn() -> F,
) -> Exchange {
    let request = |body: Value, session: Option<HeaderValue>| {
        let mut req = client
            .post(endpoint.clone())
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", &tool.protocol_version)
            .json(&body);
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        if let Some(session) = session {
            req = req.header("mcp-session-id", session);
        }
        req
    };
    let init_id = Uuid::new_v4().to_string();
    let initialize = request(
        json!({"jsonrpc":"2.0","id":init_id,"method":"initialize","params":{
            "protocolVersion":tool.protocol_version,"capabilities":{},
            "clientInfo":{"name":"OpenEmployee","version":env!("CARGO_PKG_VERSION")}
        }}),
        None,
    );
    // Each request can carry a credential. An earlier check cannot authorize
    // another message after waiting for the server to respond.
    if !authorized().await {
        return Exchange::NotCalled;
    }
    let Ok(initial) = initialize.send().await else {
        return Exchange::NotCalled;
    };
    let session = initial.headers().get("mcp-session-id").cloned();
    if session.as_ref().is_some_and(|s| {
        s.to_str().map_or(true, |value| {
            value.len() > 256 || !value.bytes().all(|b| b.is_ascii_graphic())
        })
    }) {
        return Exchange::NotCalled;
    }
    let Some(initial) = reply(initial, token).await else {
        return Exchange::NotCalled;
    };
    if initial["jsonrpc"] != "2.0"
        || initial["id"] != init_id
        || !initial["error"].is_null()
        || initial["result"]["protocolVersion"] != tool.protocol_version
        || !initial["result"]["capabilities"]["tools"].is_object()
        || !authorized().await
    {
        return Exchange::NotCalled;
    }
    let initialized = request(
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        session.clone(),
    )
    .send()
    .await;
    if !initialized.is_ok_and(|response| response.status().is_success()) {
        return Exchange::NotCalled;
    }
    let mut arguments = effect.arguments.clone();
    if let Some(name) = &tool.resource_argument {
        arguments.insert(name.clone(), json!(effect.target.resource));
    }
    let external_id = attempt.to_string();
    let call = request(
        json!({"jsonrpc":"2.0","id":external_id,"method":"tools/call",
        "params":{"name":tool.name,"arguments":arguments}}),
        session,
    );
    // A completed handshake does not authorize the business effect.
    if !authorized().await {
        return Exchange::NotCalled;
    }
    Exchange::PossibleCall(call_tool(call, token, &external_id).await)
}

async fn call_tool(call: RequestBuilder, token: Option<&str>, expected_id: &str) -> Option<Value> {
    let output = reply(call.send().await.ok()?, token).await?;
    if output["jsonrpc"] != "2.0"
        || output["id"] != expected_id
        || !output["error"].is_null()
        || !output["result"].is_object()
        || output["result"]["isError"] == true
    {
        return None;
    }
    Some(output)
}

async fn reply(mut response: Response, token: Option<&str>) -> Option<Value> {
    if !response.status().is_success() {
        return None;
    }
    let is_stream = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream"));
    if !is_stream {
        return crate::execute::bounded_json(response, 64_000, token).await;
    }
    // Use the first complete JSON-RPC reply. Notifications do not verify a call.
    let mut bytes = Vec::new();
    while let Some(part) = response.chunk().await.ok()? {
        if bytes.len() + part.len() > 64_000 {
            return None;
        }
        bytes.extend_from_slice(&part);
        let Some(line) = bytes.iter().rposition(|b| *b == b'\n') else {
            continue;
        };
        if let Ok(text) = std::str::from_utf8(&bytes[..=line]) {
            for row in text.lines() {
                if let Some(data) = row.strip_prefix("data:")
                    && !token.is_some_and(|secret| data.contains(secret))
                    && let Ok(value) = serde_json::from_str::<Value>(data.trim())
                    && !value["id"].is_null()
                {
                    if token
                        .is_some_and(|secret| crate::execute::contains_credential(&value, secret))
                    {
                        return None;
                    }
                    return Some(value);
                }
            }
        }
    }
    None
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[tokio::test]
    async fn mcp_calls_only_the_bound_tool_after_a_matching_handshake() {
        let calls = Arc::new(AtomicUsize::new(0));
        let app=Router::new().route("/mcp",post({
            let calls=calls.clone();
            move |headers:HeaderMap,Json(input):Json<Value>|{
                let calls=calls.clone();
                async move {
                    match input["method"].as_str() {
                        Some("initialize")=>([( "mcp-session-id","fixture-session")],
                            Json(json!({"jsonrpc":"2.0","id":input["id"],
                               "result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}}))).into_response(),
                        Some("notifications/initialized")=>StatusCode::ACCEPTED.into_response(),
                        Some("tools/call")=>{
                            assert_eq!(headers["mcp-session-id"],"fixture-session");
                            assert_eq!(input["params"]["name"],"update_invoice");
                            assert_eq!(input["params"]["arguments"],json!({"record":"invoice-42","status":"matched"}));
                            calls.fetch_add(1,Ordering::SeqCst);
                            let reply=json!({"jsonrpc":"2.0","id":input["id"],
                                "result":{"isError":false,"structuredContent":{"receipt":"fixture-proof"}}});
                            ([( "content-type","text/event-stream")],format!("event: message\ndata: {reply}\n\n")).into_response()
                        },
                        _=>StatusCode::BAD_REQUEST.into_response(),
                    }
                }
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let destination =
            Url::parse(&format!("http://{}/mcp", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = Client::builder().no_proxy().build().unwrap();
        let effect = Effect {
            capability: "billing.reconcile".into(),
            target: openemployee_domain::Target {
                connection: Uuid::new_v4(),
                resource: "invoice-42".into(),
            },
            arguments: std::collections::BTreeMap::from([("status".into(), json!("matched"))]),
        };
        let mut tool = McpTool {
            name: "update_invoice".into(),
            protocol_version: "2025-06-18".into(),
            resource_argument: Some("record".into()),
        };
        assert!(matches!(
            exchange(
                &client,
                destination.clone(),
                &tool,
                &effect,
                Uuid::new_v4(),
                None,
                || async { true }
            )
            .await,
            Exchange::NotCalled
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        tool.protocol_version = "2025-11-25".into();
        let Exchange::PossibleCall(Some(result)) = exchange(
            &client,
            destination,
            &tool,
            &effect,
            Uuid::new_v4(),
            None,
            || async { true },
        )
        .await
        else {
            panic!("expected exact JSON-RPC response")
        };
        assert_eq!(
            result["result"]["structuredContent"]["receipt"],
            "fixture-proof"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        server.abort();
    }
}
