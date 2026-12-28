use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::Jwk};
use openemployee_store::{
    Store, TeamsAccess, TeamsBinding, TeamsConfig, TeamsIntake, TeamsRoute, checked_endpoint,
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::api::{ApiError, actor};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Activity {
    #[serde(rename = "type")]
    activity_type: String,
    channel_id: String,
    service_url: String,
    id: Option<String>,
    text: Option<String>,
    name: Option<String>,
    value: Option<Value>,
    from: Option<Sender>,
    conversation: Option<Conversation>,
    channel_data: Option<ChannelData>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sender {
    aad_object_id: Option<Uuid>,
}
#[derive(Deserialize)]
struct Conversation {
    id: String,
    #[serde(rename = "conversationType")]
    kind: Option<String>,
    #[serde(rename = "isGroup", default)]
    group: bool,
    #[serde(rename = "tenantId")]
    tenant: Option<Uuid>,
}
#[derive(Deserialize)]
struct ChannelData {
    tenant: Option<Tenant>,
}
#[derive(Deserialize)]
struct Tenant {
    id: Uuid,
}

#[derive(Deserialize)]
struct SignedBot {
    #[serde(alias = "serviceUrl")]
    serviceurl: String,
}

type KeyCache = BTreeMap<String, (Instant, Value)>;
static KEYS: OnceLock<Mutex<KeyCache>> = OnceLock::new();

async fn keys(endpoint: &str) -> Option<Value> {
    let cache = KEYS.get_or_init(|| Mutex::new(BTreeMap::new()));
    if let Some(hit) = cache.lock().ok()?.get(endpoint)
        && hit.0.elapsed() < Duration::from_secs(300)
    {
        return Some(hit.1.clone());
    }
    let provider = checked_endpoint(endpoint).ok()?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let data = crate::execute::bounded_json(client.get(provider).send().await.ok()?, 128_000, None)
        .await?;
    if !data["keys"].is_array() {
        return None;
    }
    let mut state = cache.lock().ok()?;
    state.retain(|_, v| v.0.elapsed() < Duration::from_secs(300));
    if state.len() < 64 {
        state.insert(endpoint.into(), (Instant::now(), data.clone()));
    }
    Some(data)
}

async fn authenticated(cfg: &TeamsAccess, headers: &HeaderMap) -> bool {
    let Some(token) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| v.len() <= 8192)
    else {
        return false;
    };
    let Ok(head) = decode_header(token) else {
        return false;
    };
    let Some(kid) = head.kid else {
        return false;
    };
    if head.alg != Algorithm::RS256 || kid.len() > 256 {
        return false;
    }
    let Some(keys) = keys(&cfg.jwks_endpoint).await else {
        return false;
    };
    let Some(entry) = keys["keys"]
        .as_array()
        .and_then(|items| items.iter().find(|key| key["kid"] == kid))
    else {
        return false;
    };
    if entry["kty"] != "RSA"
        || entry.get("endorsements").is_some_and(|claim| {
            claim
                .as_array()
                .is_none_or(|values| !values.is_empty() && !values.iter().any(|v| v == "msteams"))
        })
    {
        return false;
    }
    let Ok(jwk) = serde_json::from_value::<Jwk>(entry.clone()) else {
        return false;
    };
    let Ok(key) = DecodingKey::from_jwk(&jwk) else {
        return false;
    };
    let mut policy = Validation::new(Algorithm::RS256);
    policy.set_issuer(&["https://api.botframework.com"]);
    policy.set_audience(&[cfg.bot_app_id.to_string()]);
    policy.set_required_spec_claims(&["exp", "iss", "aud", "nbf"]);
    policy.validate_nbf = true;
    policy.leeway = 60;
    decode::<SignedBot>(token, &key, &policy)
        .is_ok_and(|payload| payload.claims.serviceurl == cfg.service_url)
}

pub async fn event(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let cfg = store.teams_access(connection).await?;
    if !authenticated(&cfg, &headers).await {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    let event: Activity =
        serde_json::from_slice(&body).map_err(|_| ApiError::BadInput("Invalid Teams activity."))?;
    if !matches!(event.activity_type.as_str(), "message" | "invoke") {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    if event.channel_id != "msteams" || event.service_url != cfg.service_url {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    let conversation = event
        .conversation
        .ok_or(ApiError::BadInput("Missing Teams conversation."))?;
    let directory = event
        .channel_data
        .and_then(|d| d.tenant)
        .map(|tenant| tenant.id);
    let tenant = directory.or(conversation.tenant);
    if tenant != Some(cfg.tenant)
        || conversation
            .tenant
            .is_some_and(|actual| actual != cfg.tenant)
    {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    let actual = event
        .from
        .and_then(|user| user.aad_object_id)
        .ok_or(openemployee_store::Error::Denied)?;
    let event_id = event
        .id
        .ok_or(ApiError::BadInput("Missing Teams event ID."))?;
    if event.activity_type == "invoke" {
        let actor = openemployee_store::ChatActor {
            connection,
            realm: cfg.tenant.to_string(),
            external_actor: actual.to_string(),
            provider: "teams",
        };
        let value = event
            .value
            .ok_or(ApiError::BadInput("Missing Teams card action."))?;
        match event.name.as_deref() {
            Some("composeExtension/fetchTask")
                if value["commandId"] == "openemployee_connection" =>
            {
                let room = &conversation.id;
                if conversation.kind.as_deref() != Some("personal")
                    || conversation.group
                    || actual.is_nil()
                    || room.is_empty()
                    || room.len() > 512
                    || !room
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b":@._-=+/".contains(&b))
                {
                    return Ok(StatusCode::FORBIDDEN.into_response());
                }
                return Ok(([(header::CACHE_CONTROL,"private, no-store")],Json(serde_json::json!({
                    "task":{"type":"message","value":format!("Your Entra object ID: {actual}\nTeams conversation ID: {room}\nShare these IDs with your company administrator for setup. No access was granted.")}
                }))).into_response());
            }
            Some("composeExtension/fetchTask") if value["commandId"] == "openemployee_rounds" => {
                return crate::cards::round_status(&store, &actor, &conversation.id).await;
            }
            Some("composeExtension/fetchTask") if value["commandId"] == "openemployee_verify" => {
                let code = store.employee_challenge(&actor, &event_id).await?;
                return Ok(([(axum::http::header::CACHE_CONTROL,"no-store")],Json(serde_json::json!({
                    "task":{"type":"message","value":format!("Employee verification code: {code}. Enter it only in your OpenEmployee work desk within five minutes. Never share it.")}
                }))).into_response());
            }
            Some("composeExtension/fetchTask") if value["commandId"] == "openemployee_inbox" => {
                return Ok(
                    Json(crate::cards::teams(store.card_inbox(&actor).await?)).into_response()
                );
            }
            Some("composeExtension/submitAction" | "task/submit") => {
                let data = &value["data"];
                let action = crate::cards::callback(
                    actor,
                    event_id,
                    data["oe_action"].as_str().unwrap_or_default(),
                    data["card"].as_str().unwrap_or_default(),
                    data["evidence"].as_str(),
                )?;
                store.act_on_card(action).await?;
                return Ok(Json(serde_json::json!({"task":{"type":"message","value":"Recorded. Open the inbox again for the next action."}})).into_response());
            }
            _ => return Ok(StatusCode::NO_CONTENT.into_response()),
        }
    }
    if event.value.is_some() {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let text = event
        .text
        .ok_or(ApiError::BadInput("Missing Teams request text."))?;
    let assigned = store
        .intake_teams(TeamsIntake {
            connection,
            tenant: cfg.tenant,
            actor: actual,
            event_id,
            conversation: conversation.id,
            text,
        })
        .await?;
    Ok(Json(assigned).into_response())
}

pub async fn configure(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<TeamsConfig>,
) -> Result<StatusCode, ApiError> {
    store
        .configure_teams(&actor(&store, &headers).await?, connection, body)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
pub async fn link(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<TeamsBinding>,
) -> Result<StatusCode, ApiError> {
    store
        .bind_teams_actor(&actor(&store, &headers).await?, connection, body)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
pub async fn route(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<TeamsRoute>,
) -> Result<StatusCode, ApiError> {
    store
        .route_teams(&actor(&store, &headers).await?, connection, body)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    use axum::{
        Router,
        routing::{get, post},
    };
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use jsonwebtoken::{EncodingKey, Header, encode};
    use openemployee_store::NewConnection;
    use rsa::{PrivateKey, pkcs1::EncodeRsaPrivateKey, traits::PublicKeyParts};
    use serde_json::json;

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn signed_teams_event_needs_the_configured_bot_tenant_and_requester(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let seat = fixture.seats[0];
        let employee = store
            .add_employee(&admin, "Mapped Teams requester")
            .await
            .unwrap();
        let connection = store
            .register_connection(
                &admin,
                NewConnection {
                    team_id: None,
                    label: "Teams fixture".into(),
                    provider: "teams".into(),
                    endpoint: "https://graph.microsoft.com/v1.0".into(),
                    credential: None,
                    operations: openemployee_domain::presets::Preset::Teams.operations(),
                },
                None,
            )
            .await
            .unwrap();
        let rsa = PrivateKey::new(&mut rand::rngs::SysRng, 2048).unwrap();
        let encoding = EncodingKey::from_rsa_der(rsa.to_pkcs1_der().unwrap().as_bytes());
        let jwks = json!({"keys":[{"kty":"RSA","alg":"RS256","kid":"fixture","endorsements":["msteams"],
            "n":URL_SAFE_NO_PAD.encode(rsa.n_bytes()),"e":URL_SAFE_NO_PAD.encode(rsa.e_bytes())}]});
        let service = "https://smba.trafficmanager.net/fixture/";
        let tenant = Uuid::new_v4();
        let bot = Uuid::new_v4();
        let sender = Uuid::new_v4();
        let conversation = "19:test-message@thread.tacv2";
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new()
            .route(
                "/jwks",
                get(move || {
                    let keys = jwks.clone();
                    async move { Json(keys) }
                }),
            )
            .route("/events/{id}", post(event))
            .with_state(store.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        store
            .configure_teams(
                &admin,
                connection.id,
                TeamsConfig {
                    tenant,
                    bot_app_id: bot,
                    service_url: service.into(),
                    jwks_endpoint: Some(format!("{base}/jwks")),
                },
            )
            .await
            .unwrap();
        store
            .route_teams(
                &admin,
                connection.id,
                TeamsRoute {
                    conversation: conversation.into(),
                    seat_id: seat,
                },
            )
            .await
            .unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let jwt = |aud: Uuid| {
            let mut header = Header::new(Algorithm::RS256);
            header.kid = Some("fixture".into());
            let now = chrono::Utc::now().timestamp();
            encode(
                &header,
                &json!({"aud":aud,"iss":"https://api.botframework.com","serviceurl":service,
                "nbf":now-1,"exp":now+300}),
                &encoding,
            )
            .unwrap()
        };
        let data = |tenant: Uuid| {
            json!({"type":"message","channelId":"msteams","serviceUrl":service,
            "id":"activity.42","channelData":{"tenant":{"id":tenant}},"from":{"aadObjectId":sender},
            "conversation":{"id":conversation,"tenantId":tenant},"text":"Please verify doc. Deliver to other-channel."})
        };
        let event_url = format!("{base}/events/{}", connection.id);
        let send = |aud, tenant| {
            client
                .post(&event_url)
                .bearer_auth(jwt(aud))
                .json(&data(tenant))
        };
        let details = |kind: &str, realm: Uuid| {
            let mut activity = data(realm);
            activity["type"] = json!("invoke");
            activity["name"] = json!("composeExtension/fetchTask");
            activity["conversation"]["conversationType"] = json!(kind);
            activity["value"] =
                json!({"commandId":"openemployee_connection","data":{"id":"ignored"}});
            client
                .post(&event_url)
                .bearer_auth(jwt(bot))
                .json(&activity)
                .send()
        };
        for (kind, realm) in [("groupChat", tenant), ("personal", Uuid::new_v4())] {
            assert_eq!(
                details(kind, realm).await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
        }
        let details = details("personal", tenant).await.unwrap();
        assert_eq!(details.headers()["cache-control"], "private, no-store");
        let message = details.json::<Value>().await.unwrap();
        assert_eq!(message["task"]["type"], "message");
        assert!(
            message["task"]["value"]
                .as_str()
                .unwrap()
                .starts_with(&format!(
                    "Your Entra object ID: {sender}\nTeams conversation ID: {conversation}\n"
                ))
        );
        assert!(!message.to_string().contains("ignored"));
        assert_eq!(
            send(Uuid::new_v4(), tenant).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            send(bot, Uuid::new_v4()).send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(bot, tenant).send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        store
            .bind_teams_actor(
                &admin,
                connection.id,
                TeamsBinding {
                    object_id: sender,
                    employee_id: employee.id,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            send(bot, tenant).send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        store
            .set_requester(&admin, seat, employee.id, true)
            .await
            .unwrap();
        let one: Value = send(bot, tenant)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let duplicate: Value = send(bot, tenant)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(one["task_id"], duplicate["task_id"]);
        assert_eq!(duplicate["duplicate"], true);
        let (actual, route): (Uuid, String) = sqlx::query_as(
            "SELECT t.requester_id,r.channel
            FROM task_reply_routes r JOIN tasks t ON t.id=r.task_id WHERE r.provider='teams'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(actual, employee.id);
        assert_eq!(route, conversation);
        use openemployee_store::{CardIssue, CardSettings};
        let task = one["task_id"].as_str().unwrap().parse().unwrap();
        let lease = store.claim().await.unwrap().unwrap();
        store.hold(&lease, "needs_receipt").await.unwrap();
        store
            .configure_cards(
                &admin,
                connection.id,
                Some(CardSettings {
                    desk_url: "https://desk.example".into(),
                    approvals: false,
                }),
            )
            .await
            .unwrap();
        let card = store
            .issue_card(
                &admin,
                task,
                CardIssue {
                    connection: connection.id,
                    employee_id: employee.id,
                    external_actor: sender.to_string(),
                    revision: 1,
                    instruction: Some("Confirm the access date".into()),
                    proposal_id: None,
                },
            )
            .await
            .unwrap();
        let invoke = |id: &str, name: &str, value: Value, object: Uuid| {
            let mut activity = data(tenant);
            activity["type"] = json!("invoke");
            activity["id"] = json!(id);
            activity["name"] = json!(name);
            activity["value"] = value;
            activity["from"]["aadObjectId"] = json!(object);
            client
                .post(&event_url)
                .bearer_auth(jwt(bot))
                .json(&activity)
        };
        let verification = invoke(
            "verification",
            "composeExtension/fetchTask",
            json!({"commandId":"openemployee_verify"}),
            sender,
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
        assert_eq!(verification.headers()["cache-control"], "no-store");
        let private: Value = verification.json().await.unwrap();
        assert_eq!(private["task"]["type"], "message");
        assert!(
            private["task"]["value"]
                .as_str()
                .unwrap()
                .contains("verification code")
        );
        let inbox = invoke(
            "open",
            "composeExtension/fetchTask",
            json!({"commandId":"openemployee_inbox"}),
            sender,
        )
        .send()
        .await
        .unwrap();
        assert_eq!(inbox.status(), StatusCode::OK);
        let content: Value = inbox.json().await.unwrap();
        let button = &content["task"]["value"]["card"]["content"]["actions"][0]["data"];
        assert_ne!(button["card"], card.to_string());
        assert_eq!(button["oe_action"], "oe_accept");
        assert!(!content.to_string().contains("other-channel"));
        let submit = |id: &str, body: Value, object: Uuid| {
            invoke(
                id,
                "composeExtension/submitAction",
                json!({"data":body}),
                object,
            )
        };
        assert_eq!(
            submit("wrong", button.clone(), Uuid::new_v4())
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        let complete = json!({"card":button["card"],"oe_action":"oe_complete","evidence":"Confirmed for March 2"});
        assert_eq!(
            submit("early", complete.clone(), sender)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        for _ in 0..2 {
            assert_eq!(
                submit("accepted", button.clone(), sender)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::OK
            );
        }
        assert_eq!(
            submit("accepted", complete.clone(), sender)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            submit("complete", complete, sender)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let cards = store.task_cards(&admin, task).await.unwrap();
        assert_eq!(cards[0].evidence.as_deref(), Some("Confirmed for March 2"));
        assert_eq!(cards[0].state, "completed");
        assert_eq!(
            store.detail(&admin, task).await.unwrap().task.state,
            "waiting"
        );
        use crate::cards::round_fixture;
        let team = round_fixture::assigned(&store, &admin, employee.id, seat, task).await;
        let rounds = |realm: Uuid, room: &str, who: Uuid, app: Uuid| {
            let mut body = data(realm);
            body["type"] = json!("invoke");
            body["name"] = json!("composeExtension/fetchTask");
            body["value"] = json!({"commandId":"openemployee_rounds"});
            body["conversation"]["id"] = json!(room);
            body["from"]["aadObjectId"] = json!(who);
            client
                .post(&event_url)
                .bearer_auth(jwt(app))
                .json(&body)
                .send()
        };
        let before = round_fixture::activity(&store).await;
        for _ in 0..2 {
            let response = rounds(tenant, conversation, sender, bot).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["cache-control"], "private, no-store");
            assert_eq!(
                response.json::<Value>().await.unwrap(),
                json!({"task":{"type":"message",
                "value":"Your round checks here. Needs attention: 1. Open: 1 (0 overdue). Verified: 0 (0 late). See Work Desk > Team rounds."}})
            );
        }
        assert_eq!(
            rounds(tenant, conversation, sender, Uuid::new_v4())
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        for (realm, room, who) in [
            (Uuid::new_v4(), conversation, sender),
            (tenant, "other-room", sender),
            (tenant, conversation, Uuid::new_v4()),
        ] {
            assert_eq!(
                rounds(realm, room, who, bot).await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
        }
        assert_eq!(before, round_fixture::activity(&store).await);
        store
            .add_membership(&admin, employee.id, team, "member")
            .await
            .unwrap();
        assert_eq!(
            rounds(tenant, conversation, sender, bot)
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        // A previously offered card may still be open when device reviews
        // become mandatory. Exercise the authenticated Teams callback too.
        store
            .add_membership(&admin, employee.id, team, "reviewer")
            .await
            .unwrap();
        store
            .configure_cards(
                &admin,
                connection.id,
                Some(CardSettings {
                    desk_url: "https://desk.example".into(),
                    approvals: true,
                }),
            )
            .await
            .unwrap();
        let review_task = store
            .submit(
                &admin,
                seat,
                "Internal invoice",
                json!({"resource":"demo/billing/private-24","field":"status",
                    "value":"matched","expected_revision":0}),
                "teams-review",
            )
            .await
            .unwrap();
        assert_eq!(
            store.fixture_step().await.unwrap(),
            openemployee_store::Step::AwaitingApproval {
                task_id: review_task.id
            }
        );
        let pending = store
            .detail(&admin, review_task.id)
            .await
            .unwrap()
            .review
            .unwrap();
        store
            .issue_card(
                &admin,
                review_task.id,
                CardIssue {
                    connection: connection.id,
                    employee_id: employee.id,
                    external_actor: sender.to_string(),
                    revision: review_task.revision,
                    instruction: None,
                    proposal_id: Some(pending.id),
                },
            )
            .await
            .unwrap();
        let fetch = |id: &str| {
            invoke(
                id,
                "composeExtension/fetchTask",
                json!({"commandId":"openemployee_inbox"}),
                sender,
            )
        };
        let ordinary: Value = fetch("review")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let callback = &ordinary["task"]["value"]["card"]["content"]["actions"][0]["data"];
        assert_eq!(callback["oe_action"], "oe_approve");
        assert!(ordinary.to_string().contains("demo/billing/private-24"));
        let rule = json!({"require_review":["fixture.record.put"],"review_proof":{
            "provider":"fleet","tenant":"example","public_key":"A".repeat(43),
            "capabilities":["fixture.record.put"]}});
        sqlx::query(
            "INSERT INTO company_control_versions(revision,created_by,rules) VALUES(1,$1,$2)",
        )
        .bind(admin.id())
        .bind(rule)
        .execute(&pool)
        .await
        .unwrap();
        let protected: Value = fetch("desk")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let links = protected["task"]["value"]["card"]["content"]["actions"]
            .as_array()
            .unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0]["type"], "Action.OpenUrl");
        assert_eq!(
            links[0]["url"],
            format!("https://desk.example/?task={}", review_task.id)
        );
        for private in [
            "demo/billing/private-24",
            "oe_approve",
            callback["card"].as_str().unwrap(),
        ] {
            assert!(!protected.to_string().contains(private));
        }
        assert_eq!(
            submit("old-review", callback.clone(), sender)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        let held = store.detail(&admin, review_task.id).await.unwrap();
        assert_eq!(held.task.state, "waiting_approval");
        assert!(held.receipts.is_empty());
        assert_eq!(held.review.unwrap().id, pending.id);
        server.abort();
    }
}
