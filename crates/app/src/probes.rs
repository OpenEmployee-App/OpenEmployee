use std::time::Duration;

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::HeaderMap,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use openemployee_store::{
    CallOrigin, CallStatus, ModelProbe, ProbeResults, ProbeStart, ProbeStatus, Store,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    api::{ApiError, CredentialKey, actor},
    inference::Meter,
};

const COLORS: [(&str, &[u8]); 4] = [
    ("red", include_bytes!("../../../fixtures/probes/red.png")),
    (
        "green",
        include_bytes!("../../../fixtures/probes/green.png"),
    ),
    ("blue", include_bytes!("../../../fixtures/probes/blue.png")),
    (
        "yellow",
        include_bytes!("../../../fixtures/probes/yellow.png"),
    ),
];

pub async fn latest(
    State(store): State<Store>,
    Path(profile): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Option<ModelProbe>>, ApiError> {
    Ok(Json(
        store
            .latest_probe(&actor(&store, &headers).await?, profile)
            .await?,
    ))
}

struct Check {
    request: Value,
    expected: Value,
    tool: bool,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Options {
    #[serde(default)]
    include_schema: bool,
}

fn schema_check(model: &str) -> Check {
    // Put the random value only in the schema. A model that merely follows
    // the text prompt cannot pass by copying a demonstration from it.
    let marker = Uuid::new_v4().simple().to_string();
    Check {
        request: json!({
            "model":model,
            "messages":[{"role":"user","content":"Return one JSON object matching the response schema. Use its required marker."}],
            "max_tokens":256,
            "response_format":{"type":"json_schema","json_schema":{
                "name":"openemployee_compatibility","strict":true,
                "schema":{
                    "type":"object","additionalProperties":false,"required":["sample"],
                    "properties":{"sample":{
                        "type":"object","additionalProperties":false,"required":["marker"],
                        "properties":{"marker":{"type":"string","enum":[marker]}}
                    }}
                }
            }}
        }),
        expected: json!({"sample":{"marker":marker}}),
        tool: false,
    }
}

fn checks(model: &str) -> [Check; 4] {
    let prompt = |content: Value, expected: Value| Check {
        request: json!({"model":model,"messages":[{"role":"user","content":content}],"max_tokens":128,"response_format":{"type":"json_object"}}),
        expected,
        tool: false,
    };
    let challenge = Uuid::new_v4().simple().to_string();
    let json_check = prompt(
        json!(format!(
            "Reply with exactly one JSON object containing the key challenge and the string value {challenge}."
        )),
        json!({"challenge":challenge}),
    );
    let tool = Check {
        request: json!({"model":model,"messages":[{"role":"user","content":format!("Call echo_check with challenge {challenge}.")}],
          "max_tokens":128,"tool_choice":{"type":"function","function":{"name":"echo_check"}},
          "tools":[{"type":"function","function":{"name":"echo_check","parameters":{"type":"object",
             "properties":{"challenge":{"type":"string"}},"required":["challenge"],"additionalProperties":false}}}]}),
        expected: json!({"challenge":challenge}),
        tool: true,
    };
    let marker = Uuid::new_v4().simple().to_string();
    let context = prompt(
        json!(format!(
            "Marker: {marker}\n{}\nReturn JSON with the first line's marker as the string value of marker.",
            "fixture ".repeat(2048)
        )),
        json!({"marker":marker}),
    );
    let mut content = vec![
        json!({"type":"text","text":"Read the four color swatches in order. Return JSON with key colors containing an array of four lowercase names. Each is red, green, blue or yellow. Repetitions are possible."}),
    ];
    let mut colors = Vec::new();
    for index in &Uuid::new_v4().as_bytes()[..4] {
        let (color, bytes) = COLORS[usize::from(*index) % 4];
        colors.push(color);
        content.push(json!({"type":"image_url","image_url":{"url":format!("data:image/png;base64,{}",STANDARD.encode(bytes))}}));
    }
    [
        json_check,
        tool,
        context,
        prompt(Value::Array(content), json!({"colors":colors})),
    ]
}

fn answer(body: &Value, tool: bool) -> Option<Value> {
    let message = crate::inference::completed_message(body, tool).ok()?;
    let content = if tool {
        let [call] = message["tool_calls"].as_array()?.as_slice() else {
            return None;
        };
        if call["type"] != "function" || call["function"]["name"] != "echo_check" {
            return None;
        }
        call["function"]["arguments"].as_str()?
    } else {
        message["content"].as_str()?
    };
    serde_json::from_str::<crate::unique_json::Unique>(content)
        .ok()
        .map(|v| v.0)
}

async fn probe(
    meter: Meter<'_>,
    client: &reqwest::Client,
    endpoint: &str,
    token: Option<&str>,
    check: Check,
) -> Result<ProbeStatus, openemployee_store::Error> {
    let mut request = client.post(endpoint).json(&check.request);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    meter
        .send(request, 32_768, token, |status, body| {
            if status.is_some_and(|code| matches!(code.as_u16(), 400 | 413 | 415 | 422)) {
                return (CallStatus::Rejected, ProbeStatus::Rejected);
            }
            if status.is_none_or(|code| !code.is_success()) {
                return (CallStatus::Unavailable, ProbeStatus::Unavailable);
            }
            let result = body.and_then(|data| answer(&data, check.tool));
            if result.as_ref() == Some(&check.expected) {
                (CallStatus::Success, ProbeStatus::Verified)
            } else {
                (CallStatus::Invalid, ProbeStatus::Inconclusive)
            }
        })
        .await
}

#[test]
fn an_incomplete_echo_is_not_proof_of_tool_support() {
    let mut body = json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant",
        "tool_calls":[{"type":"function","function":{"name":"echo_check","arguments":"{}"}}]}}]});
    assert_eq!(answer(&body, true), Some(json!({})));
    assert!(answer(&body, false).is_none());
    body["choices"][0]["finish_reason"] = json!("length");
    assert!(answer(&body, true).is_none());
}

pub async fn run(
    State(store): State<Store>,
    Path(profile): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    Query(options): Query<Options>,
    headers: HeaderMap,
) -> Result<Json<ModelProbe>, ApiError> {
    let admin = actor(&store, &headers).await?;
    let request_id = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .ok_or(ApiError::BadInput("An Idempotency-Key header is required."))?;
    let (id, model) = match store
        .start_probe_with_schema(&admin, profile, request_id, options.include_schema)
        .await?
    {
        ProbeStart::Existing(previous) => return Ok(Json(previous)),
        ProbeStart::Run { id, model } => (id, model),
    };
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| ApiError::BadInput("Model client unavailable."))?;
    let endpoint = openemployee_store::checked_endpoint(&model.profile.endpoint)?;
    let secret = model.credential(key.0.as_deref())?;
    let call = |slot, check| {
        probe(
            Meter {
                store: &store,
                profile,
                origin: CallOrigin::Probe(id, slot),
            },
            &client,
            endpoint.as_str(),
            secret.as_deref().map(String::as_str),
            check,
        )
    };
    let [mut json_object, tool_call, context, image] = checks(&model.profile.model);
    if model.profile.direct_task_replies {
        json_object.request["reasoning_effort"] = json!("none");
    }
    let (json_object, tool_call, context_16k_bytes, image_input, json_schema) = tokio::join!(
        call(0, json_object),
        call(1, tool_call),
        call(2, context),
        call(3, image),
        async {
            if options.include_schema {
                call(4, schema_check(&model.profile.model)).await.map(Some)
            } else {
                Ok(None)
            }
        }
    );
    let result = ProbeResults {
        json_object: json_object?,
        json_schema: json_schema?,
        tool_call: tool_call?,
        context_16k_bytes: context_16k_bytes?,
        image_input: image_input?,
    };
    Ok(Json(store.complete_probe(&admin, id, result).await?))
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    use axum::{Router, http::StatusCode, response::IntoResponse, routing::post};
    use openemployee_domain::integrations::{DataRule, ModelProfile};
    use openemployee_store::RegisterModel;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn structured_sample_needs_the_schema_and_an_unambiguous_response() {
        let check = schema_check("example");
        let marker = check.expected["sample"]["marker"].as_str().unwrap();
        assert!(!check.request["messages"].to_string().contains(marker));
        let format = &check.request["response_format"]["json_schema"];
        assert_eq!(format["strict"], true);
        assert_eq!(
            format["schema"]["properties"]["sample"]["properties"]["marker"]["enum"][0],
            marker
        );
        let read = |reply: String| {
            answer(
                &json!({"choices":[{"message":{"content":reply},"finish_reason":"stop"}]}),
                false,
            )
        };
        assert_eq!(
            read(check.expected.to_string()),
            Some(check.expected.clone())
        );
        assert_ne!(
            read(json!({"marker":marker}).to_string()),
            Some(check.expected.clone())
        );
        assert!(
            read(format!(
                r#"{{"sample":{{"marker":"other","marker":"{marker}"}}}}"#
            ))
            .is_none()
        );
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn synthetic_model_probe_is_bounded_idempotent_and_never_dispatches_tools(
        pool: sqlx::PgPool,
    ) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let token = store
            .bootstrap("Probe fixture", "Local admin")
            .await
            .unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let employee = store.add_employee(&admin, "Member").await.unwrap();
        let member = store.employee_session(&admin, employee.id).await.unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let app=Router::new().route("/model",post(move|Json(body):Json<Value>|{
            count.fetch_add(1,Ordering::SeqCst);
            async move {
                assert_eq!(body["model"],"synthetic");
                if body.get("tools").is_none() {
                    if body["response_format"]["type"] == "json_schema" {
                        assert_eq!(
                            body["response_format"]["json_schema"]["strict"],
                            true
                        );
                    } else {
                        assert_eq!(body["response_format"],json!({"type":"json_object"}));
                    }
                }
                let content=&body["messages"][0]["content"];
                if content.as_str().is_some_and(|text| text.starts_with("Reply with exactly")) {
                    assert_eq!(body["reasoning_effort"], "none");
                } else {
                    assert!(body.get("reasoning_effort").is_none());
                }
                let message=if content.is_array(){
                    assert_eq!(content.as_array().unwrap().len(),5);
                    return StatusCode::UNPROCESSABLE_ENTITY.into_response();
                }else if body.get("tools").is_some(){
                    json!({"tool_calls":[{"type":"function","function":{"name":"send_mail","arguments":"{}"}}]})
                }else{
                    let text=content.as_str().unwrap();
                    let result=if body["response_format"]["type"] == "json_schema" {
                        let marker = body["response_format"]["json_schema"]["schema"]
                            ["properties"]["sample"]["properties"]["marker"]["enum"][0]
                            .as_str()
                            .unwrap();
                        json!({"sample":{"marker":marker}})
                    } else if let Some(rest)=text.strip_prefix("Marker: "){
                        assert!(rest.len()>16384);
                        json!({"marker":rest.lines().next().unwrap()})
                    }else{
                        json!({"challenge":text.split_whitespace().last().unwrap().trim_end_matches('.')})
                    };
                    json!({"content":result.to_string()})
                };
                let mut value=json!({"choices":[{"message":message}],
                    "usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12,
                        "prompt_tokens_details":{"cached_tokens":3},"completion_tokens_details":{"reasoning_tokens":1}}});
                if body.get("tools").is_some() {
                    value["usage"]["cost"]=json!({"total_cost":0.000012345});
                } else if content.as_str().unwrap().starts_with("Marker: ") {
                    value["usage"]["cost"]=json!(0.050);
                    return ([("x-litellm-response-cost","0.000018")],Json(value)).into_response()
                }
                Json(value).into_response()
            }
        })).route("/probe/{id}",post(run).get(latest))
         .layer(Extension(CredentialKey(None))).with_state(store.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let model = store
            .register_model(
                &admin,
                RegisterModel {
                    credential: None,
                    profile: ModelProfile {
                        label: "Fixture".into(),
                        endpoint: format!("{base}/model"),
                        model: "synthetic".into(),
                        data: DataRule::AllAuthorized,
                        quote_review_tokens: Default::default(),
                        direct_task_replies: true,
                        omit_knowledge_answer_response_format: true,
                        omit_worker_response_format: true,
                        max_call_micros: Some(25),
                        seats: Default::default(),
                        teams: Default::default(),
                    },
                },
                None,
            )
            .await
            .unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = format!("{base}/probe/{}", model.id);
        let request = |auth: &str, key: &str| {
            client
                .post(&url)
                .bearer_auth(auth)
                .header("idempotency-key", key)
                .send()
        };
        use openemployee_store::BudgetGuard::Reviewed;
        let (a, b) = tokio::join!(
            store.set_company_budget(&admin, 99, Reviewed(None)),
            store.set_company_budget(&admin, 98, Reviewed(None))
        );
        assert!(matches!(
            (&a, &b),
            (Ok(()), Err(openemployee_store::Error::Conflict(_)))
                | (Err(openemployee_store::Error::Conflict(_)), Ok(()))
        ));
        let first = if a.is_ok() { 99 } else { 98 };
        assert_eq!(
            request(&member, "first").await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            request(&token, "first").await.unwrap().status(),
            StatusCode::CONFLICT
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        store
            .set_company_budget(&admin, 100, Reviewed(Some(first)))
            .await
            .unwrap();
        assert!(matches!(
            store
                .set_company_budget(&admin, 500, Reviewed(Some(first)))
                .await,
            Err(openemployee_store::Error::Conflict(_))
        ));
        let rates = openemployee_store::ModelRates {
            input_nanos: 1000,
            cached_input_nanos: 250,
            output_nanos: 2000,
        };
        let version = store
            .model_rates(&admin, model.id, Some((0, Some(rates))))
            .await
            .unwrap();
        assert!(
            store
                .model_rates(&admin, model.id, Some((0, None)))
                .await
                .is_err()
        );
        let reply: Value = request(&token, "first")
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(reply["ceiling_micros"], 100);
        assert_eq!(
            reply["results"],
            json!({"json_object":"verified","tool_call":"inconclusive","context_16k_bytes":"verified","image_input":"rejected"})
        );
        let duplicate: Value = request(&token, "first")
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(reply, duplicate);
        assert_eq!(
            request(&token, "second").await.unwrap().status(),
            StatusCode::CONFLICT
        );
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        let spend = store.company_spend(&admin).await.unwrap();
        assert_eq!(spend.probe_reservations, 100);
        assert_eq!(spend.task_reservations, 0);
        assert_eq!(spend.daily_ceiling, Some(100));
        store
            .model_rates(&admin, model.id, Some((version.id, None)))
            .await
            .unwrap();
        let rows: Vec<(String, Option<String>, Option<i64>)> = sqlx::query_as(
            "SELECT status,cost_source,cost_nanos FROM model_calls ORDER BY probe_slot",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            rows,
            vec![
                ("success".into(), Some("estimate".into()), Some(11750)),
                ("invalid".into(), Some("reported".into()), Some(12345)),
                ("success".into(), Some("reported".into()), Some(18000)),
                ("rejected".into(), None, None),
            ]
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM attempts")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        let latest: Value = client
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(latest, reply);
        // A routine JSON success must not confer strict-format support.
        let strict_url = format!("{url}?include_schema=true");
        let strict = |key: &str| {
            client
                .post(&strict_url)
                .bearer_auth(&token)
                .header("idempotency-key", key)
                .send()
        };
        store
            .set_company_budget(&admin, 224, Reviewed(Some(100)))
            .await
            .unwrap();
        assert_eq!(
            strict("extended").await.unwrap().status(),
            StatusCode::CONFLICT
        );
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        store
            .set_company_budget(&admin, 225, Reviewed(Some(224)))
            .await
            .unwrap();
        assert_eq!(
            strict("first").await.unwrap().status(),
            StatusCode::CONFLICT
        );
        let extra: Value = strict("extended")
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(extra["ceiling_micros"], 125);
        assert_eq!(extra["results"]["json_object"], "verified");
        assert_eq!(extra["results"]["json_schema"], "verified");
        let repeat: Value = strict("extended").await.unwrap().json().await.unwrap();
        assert_eq!(extra, repeat);
        assert_eq!(calls.load(Ordering::SeqCst), 9);
        assert_eq!(
            store
                .company_spend(&admin)
                .await
                .unwrap()
                .probe_reservations,
            225
        );
        let visible = store.catalog(&admin).await.unwrap();
        let checked = visible.iter().find(|row| row.id == model.id).unwrap();
        assert_eq!(checked.schema_probe.as_deref(), Some("verified"));
        server.abort();
    }
}
