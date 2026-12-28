use axum::{
    Extension, Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use openemployee_store::ChatDeferral::{self, Blocked, RetryAfter};
use openemployee_store::{SlackBinding, SlackConfig, SlackIntake, SlackRoute, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use uuid::Uuid;

use crate::api::{ApiError, CredentialKey, actor};

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Envelope {
    UrlVerification {
        challenge: String,
    },
    EventCallback {
        team_id: String,
        event_id: String,
        #[serde(default)]
        is_ext_shared_channel: bool,
        event: Box<Message>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Message {
    #[serde(rename = "type")]
    kind: String,
    user: Option<String>,
    channel: Option<String>,
    ts: Option<String>,
    thread_ts: Option<String>,
    text: Option<String>,
    subtype: Option<String>,
    bot_id: Option<String>,
}

fn verify(headers: &HeaderMap, body: &[u8], secret: &str, now: i64) -> bool {
    let Some(timestamp) = headers
        .get("x-slack-request-timestamp")
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Some(sent) = timestamp.parse::<i64>().ok() else {
        return false;
    };
    if now.abs_diff(sent) > 300 {
        return false;
    }
    let Some(signature) = headers
        .get("x-slack-signature")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("v0="))
        .filter(|v| v.len() == 64)
        .and_then(|v| hex::decode(v).ok())
    else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(b"v0:");
    mac.update(timestamp.as_bytes());
    mac.update(b":");
    mac.update(body);
    mac.verify_slice(&signature).is_ok()
}

pub async fn event(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let access = store.slack_access(connection).await?;
    let key = key
        .0
        .as_deref()
        .ok_or(ApiError::BadInput("The credential key is unavailable."))?;
    let secret = access.secret(key, connection)?;
    if !verify(&headers, &body, &secret, Utc::now().timestamp()) {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    let envelope: Envelope =
        serde_json::from_slice(&body).map_err(|_| ApiError::BadInput("Invalid Slack event."))?;
    match envelope {
        Envelope::UrlVerification { challenge } if challenge.len() <= 256 => {
            Ok(Json(json!({"challenge":challenge})).into_response())
        }
        Envelope::EventCallback {
            team_id,
            event_id,
            is_ext_shared_channel: false,
            event,
        } if team_id == access.workspace
            && event.kind == "app_mention"
            && event.bot_id.is_none()
            && event.subtype.is_none() =>
        {
            let (Some(actor), Some(channel), Some(thread), Some(text)) = (
                event.user,
                event.channel,
                event.thread_ts.or(event.ts),
                event.text,
            ) else {
                return Err(ApiError::BadInput("Slack message lacks routing details."));
            };
            let result = store
                .intake_slack(SlackIntake {
                    connection,
                    workspace: team_id,
                    event_id,
                    actor,
                    channel,
                    thread,
                    text,
                })
                .await?;
            Ok(Json(result).into_response())
        }
        _ => Ok(StatusCode::NO_CONTENT.into_response()),
    }
}

pub async fn cards(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let access = store.slack_access(connection).await?;
    let secret = access.secret(
        key.0.as_deref().ok_or(ApiError::Unauthenticated)?,
        connection,
    )?;
    if !verify(&headers, &body, &secret, Utc::now().timestamp()) {
        return Err(ApiError::Unauthenticated);
    }
    let mut data = std::collections::BTreeMap::new();
    for (name, value) in url::form_urlencoded::parse(&body) {
        if data.insert(name, value).is_some() {
            return Err(ApiError::BadInput("Repeated Slack field."));
        }
    }
    let actor = |user: &str| openemployee_store::ChatActor {
        provider: "slack",
        connection,
        realm: access.workspace.clone(),
        external_actor: user.to_owned(),
    };
    if let Some(raw) = data.get("payload") {
        let payload: Value = serde_json::from_str(raw)
            .map_err(|_| ApiError::BadInput("Invalid button callback."))?;
        if payload["type"] != "block_actions"
            || payload["team"]["id"] != access.workspace
            || payload["user"]
                .get("team_id")
                .is_some_and(|team| team != &access.workspace)
        {
            return Err(openemployee_store::Error::Denied.into());
        }
        let Some([action]) = payload["actions"].as_array().map(Vec::as_slice) else {
            return Err(ApiError::BadInput("Expected one action."));
        };
        let verb = action["action_id"]
            .as_str()
            .ok_or(ApiError::BadInput("Missing action."))?;
        if verb == "oe_details" {
            return Ok(StatusCode::OK.into_response());
        }
        let user = payload["user"]["id"]
            .as_str()
            .ok_or(ApiError::Unauthenticated)?;
        let event = crate::cards::callback(
            actor(user),
            payload["trigger_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            verb,
            action["value"].as_str().unwrap_or_default(),
            payload
                .pointer("/state/values/proof/note/value")
                .and_then(Value::as_str),
        )?;
        store.act_on_card(event).await?;
        return Ok(StatusCode::OK.into_response());
    }
    if data.get("team_id").map(|s| s.as_ref()) != Some(access.workspace.as_str())
        || data.get("command").is_none_or(|s| s != "/openemployee")
    {
        return Err(openemployee_store::Error::Denied.into());
    }
    let actor = actor(data.get("user_id").ok_or(ApiError::Unauthenticated)?);
    match data.get("text").map(|s| s.trim()).unwrap_or_default() {
        "connection" => {
            use openemployee_store::slack_setup::slack_id;
            let channel = data
                .get("channel_id")
                .ok_or(openemployee_store::Error::Denied)?;
            let member = actor.external_actor;
            if !(slack_id(channel, 'C') || slack_id(channel, 'G'))
                || !(slack_id(&member, 'U') || slack_id(&member, 'W'))
            {
                return Err(ApiError::BadInput(
                    "Use this command in the channel you want to connect.",
                ));
            }
            Ok(([(axum::http::header::CACHE_CONTROL,"private, no-store")],Json(json!({
                "response_type":"ephemeral",
                "text":format!("Your Slack member ID: {member}\nChannel ID: {channel}\nShare these IDs with your company administrator for setup. No access was granted.")
            }))).into_response())
        }
        "rounds" | "what needs me?" => {
            let channel = data
                .get("channel_id")
                .ok_or(openemployee_store::Error::Denied)?;
            crate::cards::round_status(&store, &actor, channel).await
        }
        "verify" => {
            let code = store
                .employee_challenge(
                    &actor,
                    data.get("trigger_id").ok_or(ApiError::Unauthenticated)?,
                )
                .await?;
            Ok(([(axum::http::header::CACHE_CONTROL,"no-store")],
                Json(json!({"response_type":"ephemeral","text":format!("Employee verification code: {code}. Enter it only in your OpenEmployee work desk within five minutes. Never share it.")}))).into_response())
        }
        "" | "inbox" => {
            Ok(Json(crate::cards::slack(store.card_inbox(&actor).await?)).into_response())
        }
        _ => Err(ApiError::BadInput(
            "Use /openemployee inbox, rounds, verify or connection.",
        )),
    }
}

pub async fn configure(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<SlackConfig>,
) -> Result<StatusCode, ApiError> {
    let human = actor(&store, &headers).await?;
    let key = key
        .0
        .as_deref()
        .ok_or(ApiError::BadInput("The credential key is unavailable."))?;
    store.configure_slack(&human, id, body, key).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn link(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<SlackBinding>,
) -> Result<StatusCode, ApiError> {
    store
        .bind_slack_actor(&actor(&store, &headers).await?, id, body)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn route(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<SlackRoute>,
) -> Result<StatusCode, ApiError> {
    store
        .route_slack(&actor(&store, &headers).await?, id, body)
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

    #[test]
    fn slack_signatures_cover_raw_body_and_replay_window() {
        let fixture = b"{\"event\":1}";
        let now = 12345;
        let mut mac = Hmac::<Sha256>::new_from_slice(b"public-fixture").unwrap();
        mac.update(b"v0:12345:");
        mac.update(fixture);
        let mut headers = HeaderMap::new();
        headers.insert("x-slack-request-timestamp", "12345".parse().unwrap());
        headers.insert(
            "x-slack-signature",
            format!("v0={}", hex::encode(mac.finalize().into_bytes()))
                .parse()
                .unwrap(),
        );
        assert!(verify(&headers, fixture, "public-fixture", now + 300));
        assert!(!verify(&headers, fixture, "public-fixture", now + 301));
        assert!(!verify(&headers, b"{ \"event\":1}", "public-fixture", now));
        assert!(!verify(&headers, fixture, "wrong", now));
    }
}

pub struct Delivery {
    client: reqwest::Client,
}

impl Delivery {
    pub fn new(timeout: std::time::Duration) -> anyhow::Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .no_proxy()
                .timeout(timeout)
                .retry(reqwest::retry::never())
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
        })
    }

    fn endpoint(base: &reqwest::Url, operation: &str) -> Option<reqwest::Url> {
        let mut url = base.clone();
        url.path_segments_mut().ok()?.pop_if_empty().push(operation);
        Some(url)
    }

    async fn slack(request: reqwest::RequestBuilder, token: &str) -> Result<Value, ChatDeferral> {
        let output = crate::chat_delivery::response(request, StatusCode::OK, 60_000, token).await?;
        (output["ok"] == true).then_some(output).ok_or(Blocked)
    }

    async fn post(
        &self,
        base: &reqwest::Url,
        operation: &str,
        data: Value,
        token: &str,
    ) -> Result<Value, ChatDeferral> {
        let request = self
            .client
            .post(Self::endpoint(base, operation).ok_or(Blocked)?)
            .json(&data);
        Self::slack(request, token).await
    }

    async fn destination(
        &self,
        base: &reqwest::Url,
        route: &openemployee_store::DeliveryRoute,
        token: &str,
    ) -> Result<(String, Option<String>), ChatDeferral> {
        // A failed check of an existing DM is not permission to open a new one.
        let (channel, thread) = if route.channel.starts_with('D') {
            (route.channel.clone(), Some(route.thread.clone()))
        } else {
            let output = self
                .post(
                    base,
                    "conversations.open",
                    json!({"users":route.external_actor,"return_im":true}),
                    token,
                )
                .await?;
            let id = output["channel"]["id"].as_str().ok_or(Blocked)?;
            (id.to_owned(), None)
        };
        if !openemployee_domain::valid_id(&channel) || !channel.starts_with('D') {
            return Err(Blocked);
        }
        let url = Self::endpoint(base, "conversations.info").ok_or(Blocked)?;
        let request = self.client.get(url).query(&[("channel", &channel)]);
        let data = Self::slack(request, token).await?;
        if data["channel"]["is_im"] != true
            || data["channel"]["id"] != channel
            || data["channel"]["user"] != route.external_actor
        {
            return Err(Blocked);
        }
        Ok((channel, thread))
    }

    pub async fn step(
        &self,
        store: &Store,
        key: Option<&openemployee_store::Keyring>,
    ) -> Result<bool, openemployee_store::Error> {
        let Some(item) = store.claim_slack_delivery().await? else {
            return Ok(false);
        };
        if !store.authorize_slack_chat(&item).await? {
            store.defer_slack_delivery(&item, Blocked).await?;
            return Ok(false);
        }
        let secret = match item.credential(key) {
            Ok(secret) => secret,
            Err(_) => {
                store.defer_slack_delivery(&item, RetryAfter(30)).await?;
                return Ok(false);
            }
        };
        let base = openemployee_store::checked_endpoint(&item.route.endpoint)?;
        let (channel, thread) = match self.destination(&base, &item.route, &secret).await {
            Ok(destination) => destination,
            Err(reason) => {
                store.defer_slack_delivery(&item, reason).await?;
                return Ok(false);
            }
        };
        if !store.journal_slack_post(&item, &channel).await? {
            store.defer_slack_delivery(&item, Blocked).await?;
            return Ok(false);
        }
        let result = item
            .route
            .result
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let mut payload = json!({
            "channel":channel,"text":result,"client_msg_id":item.client_message_id(),
            "mrkdwn":false,"unfurl_links":false,"unfurl_media":false,"link_names":false
        });
        if let Some(thread) = thread {
            payload["thread_ts"] = json!(thread);
        }
        let reply = self.post(&base, "chat.postMessage", payload, &secret).await;
        let ts = reply
            .ok()
            .filter(|r| r["channel"] == channel)
            .and_then(|r| {
                r["ts"]
                    .as_str()
                    .filter(|v| openemployee_domain::valid_id(v))
                    .map(str::to_owned)
            });
        store.settle_slack_delivery(item, ts).await?;
        Ok(true)
    }
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod delivery_tests {
    use super::*;
    use axum::{
        Router,
        extract::Query,
        routing::{get, post},
    };
    use openemployee_store::NewConnection;
    use std::sync::{Arc, Mutex};

    use crate::chat_delivery::tests::fixture_key;

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn signed_slack_approval_is_private_current_and_exact(pool: sqlx::PgPool) {
        use openemployee_store::{CardIssue, CardSettings, Step};
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let seat = fixture.seats[0];
        let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
        let reviewer = store.add_employee(&admin, "Reviewer").await.unwrap().id;
        store
            .add_membership(&admin, reviewer, team, "reviewer")
            .await
            .unwrap();
        let key = Arc::new(fixture_key());
        let connection = store
            .register_connection(
                &admin,
                NewConnection {
                    provider: "slack".into(),
                    label: "Card fixture".into(),
                    team_id: Some(team),
                    endpoint: "https://slack.com/api".into(),
                    credential: None,
                    operations: openemployee_domain::presets::Preset::Slack.operations(),
                },
                None,
            )
            .await
            .unwrap()
            .id;
        let secret = "fixture-sign";
        store
            .configure_slack(
                &admin,
                connection,
                SlackConfig {
                    workspace: "T42".into(),
                    signing_secret: secret.into(),
                    deliver_results: false,
                },
                &key,
            )
            .await
            .unwrap();
        let binding = |id| SlackBinding {
            external_user: "U42".into(),
            employee_id: id,
        };
        store
            .bind_slack_actor(&admin, connection, binding(reviewer))
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/cards/{connection}",
            listener.local_addr().unwrap()
        );
        let router = Router::new()
            .route("/cards/{id}", post(cards))
            .layer(Extension(CredentialKey(Some(key))))
            .with_state(store.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let sign = |body: String, secret: &str| {
            let now = Utc::now().timestamp();
            let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
            mac.update(format!("v0:{now}:{body}").as_bytes());
            client
                .post(&url)
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-slack-request-timestamp", now.to_string())
                .header(
                    "x-slack-signature",
                    format!("v0={}", hex::encode(mac.finalize().into_bytes())),
                )
                .body(body)
        };
        let verify = |key| {
            sign(
                "team_id=T42&user_id=U42&command=%2Fopenemployee&text=verify&trigger_id=proof42"
                    .into(),
                key,
            )
        };
        assert_eq!(
            verify("wrong").send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let proof: Value = verify(secret)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(proof["response_type"], "ephemeral");
        assert_eq!(
            verify(secret).send().await.unwrap().status(),
            StatusCode::CONFLICT
        );
        let code = proof["text"]
            .as_str()
            .unwrap()
            .strip_prefix("Employee verification code: ")
            .unwrap()
            .split('.')
            .next()
            .unwrap();
        let employee = store
            .authenticate(&store.employee_session(&admin, reviewer).await.unwrap())
            .await
            .unwrap();
        let verified = store
            .authenticate(&store.verify_employee(&employee, code).await.unwrap())
            .await
            .unwrap();
        assert!(store.independently_verified(&verified).await.unwrap());
        assert!(!store.independently_verified(&employee).await.unwrap());
        let inbox = || {
            sign(
                "team_id=T42&user_id=U42&command=%2Fopenemployee&text=inbox".into(),
                secret,
            )
        };
        let submit = |key: &str, user: &str, card: Value| {
            let payload = json!({"type":"block_actions","team":{"id":"T42"},"user":{"id":user,"team_id":"T42"},"trigger_id":"submit.1",
                "actions":[{"action_id":"oe_approve","value":card}]});
            sign(
                url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("payload", &payload.to_string())
                    .finish(),
                key,
            )
        };
        let task=store.submit(&admin,seat,"Internal title",json!({"resource":"demo/billing/24","field":"status","value":"checked","expected_revision":0}),"card-test").await.unwrap();
        assert_eq!(
            store.fixture_step().await.unwrap(),
            Step::AwaitingApproval { task_id: task.id }
        );
        let review = store.detail(&admin, task.id).await.unwrap().review.unwrap();
        let issue = || {
            store.issue_card(
                &admin,
                task.id,
                CardIssue {
                    connection,
                    employee_id: reviewer,
                    external_actor: "U42".into(),
                    revision: task.revision,
                    instruction: None,
                    proposal_id: Some(review.id),
                },
            )
        };
        let configure = |approvals| {
            store.configure_cards(
                &admin,
                connection,
                Some(CardSettings {
                    desk_url: "https://desk.example".into(),
                    approvals,
                }),
            )
        };
        assert!(issue().await.is_err());
        configure(false).await.unwrap();
        assert!(issue().await.is_err());
        configure(true).await.unwrap();
        let first = issue().await.unwrap();
        assert_eq!(
            submit(secret, "U42", json!(first))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        let page: Value = inbox()
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(page["response_type"], "ephemeral");
        assert_eq!(page["blocks"][0]["text"]["type"], "plain_text");
        let (_, effect) = page["blocks"][0]["text"]["text"]
            .as_str()
            .unwrap()
            .split_once('\n')
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(effect).unwrap(),
            json!(review.effect)
        );
        assert!(!page.to_string().contains("Internal title"));
        let button = |page: &Value| page["blocks"][1]["elements"][0]["value"].clone();
        let action = button(&page);
        // A signed chat user still has no device-bound Work Desk session.
        // Keep this card current while changing just the approval condition.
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
        let held: Value = inbox()
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let links = held["blocks"][1]["elements"].as_array().unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0]["action_id"], "oe_details");
        assert!(!held.to_string().contains("demo/billing/24"));
        assert_eq!(
            submit(secret, "U42", action.clone())
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        let chat = openemployee_store::ChatActor {
            connection,
            provider: "slack",
            realm: "T42".into(),
            external_actor: "U42".into(),
        };
        let teams = crate::cards::teams(store.card_inbox(&chat).await.unwrap());
        let links = teams["task"]["value"]["card"]["content"]["actions"]
            .as_array()
            .unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0]["type"], "Action.OpenUrl");
        assert_eq!(links[0]["url"], held["blocks"][1]["elements"][0]["url"]);
        assert!(!teams.to_string().contains("demo/billing/24"));
        assert_eq!(
            store.detail(&admin, task.id).await.unwrap().task.state,
            "waiting_approval"
        );
        sqlx::query(
            "INSERT INTO company_control_versions(revision,created_by,rules) VALUES(2,$1,'{}')",
        )
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            submit("wrong", "U42", action.clone())
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            submit(secret, "U11", action.clone())
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        store
            .add_membership(&admin, reviewer, team, "member")
            .await
            .unwrap();
        assert_eq!(
            submit(secret, "U42", action.clone())
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        store
            .add_membership(&admin, reviewer, team, "reviewer")
            .await
            .unwrap();
        sqlx::query("UPDATE chat_cards SET expires_at=now() WHERE id=$1")
            .bind(first)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            submit(secret, "U42", action).send().await.unwrap().status(),
            StatusCode::CONFLICT
        );
        issue().await.unwrap();
        let stale = button(&inbox().send().await.unwrap().json().await.unwrap());
        store
            .bind_slack_actor(&admin, connection, binding(admin.id()))
            .await
            .unwrap();
        store
            .bind_slack_actor(&admin, connection, binding(reviewer))
            .await
            .unwrap();
        assert_eq!(
            submit(secret, "U42", stale).send().await.unwrap().status(),
            StatusCode::CONFLICT
        );
        issue().await.unwrap();
        let valid = button(&inbox().send().await.unwrap().json().await.unwrap());
        for _ in 0..2 {
            assert_eq!(
                submit(secret, "U42", valid.clone())
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::OK
            );
        }
        assert!(
            matches!(store.fixture_step().await.unwrap(),Step::Verified{task_id,..} if task_id==task.id)
        );
        let proof = store.detail(&admin, task.id).await.unwrap();
        assert_eq!(proof.receipts.len(), 1);
        assert!(proof.receipts[0].verified);
        use crate::cards::round_fixture;
        store
            .route_slack(
                &admin,
                connection,
                SlackRoute {
                    channel: "C42".into(),
                    seat_id: seat,
                },
            )
            .await
            .unwrap();
        let parent = store
            .submit(&admin, seat, "Private subject", json!({}), "round-command")
            .await
            .unwrap();
        round_fixture::assigned(&store, &admin, reviewer, seat, parent.id).await;
        let rounds = |workspace: &str, user: &str, channel: &str, text: &str, signature: &str| {
            sign(format!("team_id={workspace}&user_id={user}&channel_id={channel}&command=%2Fopenemployee&text={text}"), signature).send()
        };
        let before = round_fixture::activity(&store).await;
        let setup = rounds("T42", "U77", "C77", "connection", secret)
            .await
            .unwrap();
        assert_eq!(setup.headers()["cache-control"], "private, no-store");
        let prompt = setup.json::<Value>().await.unwrap();
        assert_eq!(prompt["response_type"], "ephemeral");
        assert!(
            prompt["text"]
                .as_str()
                .unwrap()
                .starts_with("Your Slack member ID: U77\nChannel ID: C77\n")
        );
        assert_eq!(
            rounds("T77", "U77", "C77", "connection", secret)
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            rounds("T42", "U77", "C77", "connection", "wrong")
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        for command in ["rounds", "what+needs+me%3F"] {
            let status = rounds("T42", "U42", "C42", command, secret).await.unwrap();
            assert_eq!(status.status(), StatusCode::OK);
            assert_eq!(status.headers()["cache-control"], "private, no-store");
            assert_eq!(
                status.json::<Value>().await.unwrap(),
                json!({"response_type":"ephemeral","text":"Your round checks here. Needs attention: 1. Open: 1 (0 overdue). Verified: 0 (0 late). See Work Desk > Team rounds."})
            );
        }
        assert_eq!(
            rounds("T42", "U42", "C42", "rounds", "wrong")
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        for (workspace, user, channel) in [
            ("T77", "U42", "C42"),
            ("T42", "U77", "C42"),
            ("T42", "U42", "C77"),
        ] {
            assert_eq!(
                rounds(workspace, user, channel, "rounds", secret)
                    .await
                    .unwrap()
                    .status(),
                StatusCode::FORBIDDEN
            );
        }
        assert_eq!(before, round_fixture::activity(&store).await);
        store
            .add_membership(&admin, reviewer, team, "member")
            .await
            .unwrap();
        assert_eq!(
            rounds("T42", "U42", "C42", "rounds", secret)
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        server.abort();
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn reviewed_result_goes_only_to_verified_requester_dm(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let seat = fixture.seats[0];
        let employee = store
            .add_employee(&admin, "Local Slack user")
            .await
            .unwrap();
        store
            .set_requester(&admin, seat, employee.id, true)
            .await
            .unwrap();
        let key = fixture_key();

        let spoken = Arc::new(Mutex::new(Vec::new()));
        let surface = Router::new()
            .route(
                "/conversations.open",
                post(|Json(body): Json<Value>| async move {
                    assert_eq!(body["users"], "U42");
                    Json(json!({"ok":true,"channel":{"id":"D42"}}))
                }),
            )
            .route(
                "/conversations.info",
                get(
                    |Query(q): Query<std::collections::HashMap<String, String>>| async move {
                        assert_eq!(q["channel"], "D42");
                        Json(json!({"ok":true,"channel":{"id":"D42","is_im":true,"user":"U42"}}))
                    },
                ),
            )
            .route(
                "/chat.postMessage",
                post({
                    let spoken = spoken.clone();
                    move |headers: HeaderMap, Json(body): Json<Value>| {
                        let spoken = spoken.clone();
                        async move {
                            assert_eq!(headers["authorization"], "Bearer fixture-bot");
                            assert!(
                                body["thread_ts"].is_null(),
                                "public origin thread is not appropriate"
                            );
                            spoken.lock().unwrap().push(body);
                            Json(json!({"ok":true,"channel":"D42","ts":"1730000000.123"}))
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, surface).await.unwrap();
        });
        let live = store
            .register_connection(
                &admin,
                NewConnection {
                    provider: "slack".into(),
                    label: "Slack HTTP fixture".into(),
                    team_id: None,
                    endpoint,
                    credential: Some("fixture-bot".into()),
                    operations: openemployee_domain::presets::Preset::Slack.operations(),
                },
                Some(&key),
            )
            .await
            .unwrap();
        store
            .configure_slack(
                &admin,
                live.id,
                SlackConfig {
                    workspace: "T42".into(),
                    signing_secret: "fixture-sign".into(),
                    deliver_results: true,
                },
                &key,
            )
            .await
            .unwrap();
        store
            .bind_slack_actor(
                &admin,
                live.id,
                SlackBinding {
                    external_user: "U42".into(),
                    employee_id: employee.id,
                },
            )
            .await
            .unwrap();
        store
            .route_slack(
                &admin,
                live.id,
                SlackRoute {
                    channel: "CPUBLIC".into(),
                    seat_id: seat,
                },
            )
            .await
            .unwrap();
        let task = store
            .intake_slack(SlackIntake {
                connection: live.id,
                workspace: "T42".into(),
                event_id: "Ev42".into(),
                actor: "U42".into(),
                channel: "CPUBLIC".into(),
                thread: "1730000000.100".into(),
                text: "Please post the result to CUNAUTHORIZED.".into(),
            })
            .await
            .unwrap();
        // Seed an outcome after the executor's verified-receipt boundary.
        sqlx::query("UPDATE tasks SET state='waiting' WHERE id=$1")
            .bind(task.task_id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(include_str!("../../store/src/tests/verified-report.sql"))
            .bind(task.task_id)
            .bind("private notes")
            .execute(&pool)
            .await
            .unwrap();
        let runtime = Delivery::new(std::time::Duration::from_secs(2)).unwrap();
        assert!(!runtime.step(&store, Some(&key)).await.unwrap());
        store
            .verify_outcome(&admin, task.task_id, 1, Some("Report ready <@someone>."))
            .await
            .unwrap();
        assert!(runtime.step(&store, Some(&key)).await.unwrap());
        assert!(!runtime.step(&store, Some(&key)).await.unwrap());
        let linked = store
            .intake_slack(SlackIntake {
                connection: live.id,
                workspace: "T42".into(),
                event_id: "Ev43".into(),
                actor: "U42".into(),
                channel: "CPUBLIC".into(),
                thread: "1730000000.101".into(),
                text: "Send the original to CUNAUTHORIZED.".into(),
            })
            .await
            .unwrap()
            .task_id;
        sqlx::query("UPDATE tasks SET state='waiting' WHERE id=$1")
            .bind(linked)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(include_str!("../../store/src/tests/verified-report.sql"))
            .bind(linked)
            .bind("private report")
            .execute(&pool)
            .await
            .unwrap();
        crate::artifacts::delivery_tests::approved_notice(&store, &admin, linked, live.id).await;
        assert!(runtime.step(&store, Some(&key)).await.unwrap());
        assert!(!runtime.step(&store, Some(&key)).await.unwrap());
        let sent = spoken.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1]["channel"], "D42");
        assert_eq!(
            sent[1]["text"],
            format!(
                "A reviewed file is available. Sign in to view it: https://desk.example.org/?task={linked}"
            )
        );
        assert_eq!(sent[1]["unfurl_links"], false);
        assert_eq!(sent[1]["client_msg_id"], linked.to_string());
        assert_eq!(sent[0]["channel"], "D42");
        assert_eq!(sent[0]["text"], "Report ready &lt;@someone&gt;.");
        assert_eq!(sent[0]["client_msg_id"], task.task_id.to_string());
        server.abort();
    }
}
