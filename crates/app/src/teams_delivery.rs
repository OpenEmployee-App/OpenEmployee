use std::time::Duration;

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use openemployee_domain::valid_resource_part;
use openemployee_store::ChatDeferral::{self, Blocked, RetryAfter};
use openemployee_store::{
    Error, Keyring, Store, TeamsDestination, TeamsResultRoute, checked_endpoint,
};
use reqwest::{Client, Url};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    api::{ApiError, actor},
    chat_delivery::response,
};

pub(crate) struct Delivery(Client);

fn graph_url(base: &Url, parts: &[&str]) -> Result<Url, Error> {
    let mut url = base.clone();
    let mut path = url
        .path_segments_mut()
        .map_err(|_| Error::Invalid("Teams graph path"))?;
    path.pop_if_empty();
    path.extend(parts);
    drop(path);
    Ok(url)
}

fn audience(chat: &Value, destination: &TeamsDestination) -> bool {
    if chat["id"] != destination.chat_id
        || chat["chatType"] != "oneOnOne"
        || chat.get("members@odata.nextLink").is_some()
    {
        return false;
    }
    let Some(members) = chat["members"]
        .as_array()
        .filter(|members| members.len() == 2)
    else {
        return false;
    };
    let ids = members
        .iter()
        .map(|member| {
            if member["@odata.type"] != "#microsoft.graph.aadUserConversationMember"
                || member["tenantId"]
                    .as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    != Some(destination.tenant)
            {
                return None;
            }
            member["userId"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
        })
        .collect::<Option<Vec<_>>>();
    ids.is_some_and(|ids| {
        ids.contains(&destination.object_id) && ids.contains(&destination.sender_id)
    })
}

impl Delivery {
    pub(crate) fn new(timeout: Duration) -> anyhow::Result<Self> {
        Ok(Self(
            Client::builder()
                .no_proxy()
                .timeout(timeout)
                .connect_timeout(timeout.min(Duration::from_secs(5)))
                .retry(reqwest::retry::never())
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
        ))
    }

    async fn get(&self, url: Url, secret: &str) -> Result<Value, ChatDeferral> {
        response(self.0.get(url), StatusCode::OK, 64_000, secret).await
    }

    pub(crate) async fn step(&self, store: &Store, key: Option<&Keyring>) -> Result<bool, Error> {
        let Some(item) = store.claim_teams_delivery().await? else {
            return Ok(false);
        };
        let Ok(secret) = item.credential(key) else {
            store.defer_teams_delivery(&item, RetryAfter(30)).await?;
            return Ok(false);
        };
        let to = &item.destination;
        let base = checked_endpoint(&to.endpoint)?;
        let mut me = graph_url(&base, &["me"])?;
        me.query_pairs_mut().append_pair("$select", "id");
        let me = match self.get(me, &secret).await {
            Ok(value) => value,
            Err(reason) => {
                store.defer_teams_delivery(&item, reason).await?;
                return Ok(false);
            }
        };
        if me["id"].as_str().and_then(|id| Uuid::parse_str(id).ok()) != Some(to.sender_id) {
            store.defer_teams_delivery(&item, Blocked).await?;
            return Ok(false);
        }
        let mut chat = graph_url(&base, &["chats", &to.chat_id])?;
        chat.query_pairs_mut().append_pair("$expand", "members");
        let chat = match self.get(chat, &secret).await {
            Ok(value) => value,
            Err(reason) => {
                store.defer_teams_delivery(&item, reason).await?;
                return Ok(false);
            }
        };
        if !audience(&chat, to) || !store.journal_teams_post(&item).await? {
            store.defer_teams_delivery(&item, Blocked).await?;
            return Ok(false);
        }
        let target = graph_url(&base, &["chats", &to.chat_id, "messages"])?;
        let request = self.0.post(target).json(&json!({
            "body":{"contentType":"text","content":to.result},
        }));
        let receipt = response(request, StatusCode::CREATED, 64_000, &secret)
            .await
            .ok()
            .filter(|proof| proof["chatId"] == to.chat_id)
            .and_then(|proof| {
                proof["id"]
                    .as_str()
                    .filter(|id| valid_resource_part(id))
                    .map(str::to_owned)
            });
        store.settle_teams_delivery(item, receipt).await?;
        Ok(true)
    }
}

pub(crate) async fn bind(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<TeamsResultRoute>,
) -> Result<StatusCode, ApiError> {
    store
        .bind_teams_result(&actor(&store, &headers).await?, connection, input)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn unbind(
    State(store): State<Store>,
    Path((connection, object)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .unbind_teams_result(&actor(&store, &headers).await?, connection, object)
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
    use openemployee_store::{NewConnection, TeamsBinding, TeamsConfig, TeamsIntake, TeamsRoute};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn reviewed_teams_result_checks_current_private_audience_and_does_not_repeat(
        pool: sqlx::PgPool,
    ) {
        const PRIVATE_CHAT: &str = "19:verified@unq.gbl.spaces";
        const ORIGINAL_CHAT: &str = "19:team@thread.tacv2";
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let seat = fixture.seats[0];
        let requester = store.add_employee(&admin, "Teams requester").await.unwrap();
        store
            .set_requester(&admin, seat, requester.id, true)
            .await
            .unwrap();
        let tenant = Uuid::new_v4();
        let sender = Uuid::new_v4();
        let requester_id = Uuid::new_v4();
        let extra_member = Arc::new(AtomicBool::new(true));
        let withhold_receipt = Arc::new(AtomicBool::new(false));
        let posts = Arc::new(Mutex::new(Vec::new()));
        let graph = Router::new()
            .route("/v1.0/me", get(move || async move { Json(json!({"id":sender})) }))
            .route("/v1.0/chats/{chat}", get({
                let extra_member = extra_member.clone();
                move |Path(chat): Path<String>| {
                    let extra_member = extra_member.clone();
                    async move {
                        assert_eq!(chat, PRIVATE_CHAT);
                        let member = |id: Uuid| json!({
                            "@odata.type":"#microsoft.graph.aadUserConversationMember","userId":id,"tenantId":tenant
                        });
                        let mut members = vec![member(requester_id), member(sender)];
                        if extra_member.load(Ordering::SeqCst) { members.push(member(Uuid::new_v4())); }
                        Json(json!({"id":chat,"chatType":"oneOnOne","members":members}))
                    }
                }
            }))
            .route("/v1.0/chats/{chat}/messages", post({
                let posts = posts.clone();
                let withhold_receipt = withhold_receipt.clone();
                move |Path(chat): Path<String>, headers: HeaderMap, Json(body): Json<Value>| {
                    let posts = posts.clone();
                    let withhold_receipt = withhold_receipt.clone();
                    async move {
                        assert_eq!(chat, PRIVATE_CHAT);
                        assert_eq!(headers["authorization"], "Bearer fixture-graph");
                        posts.lock().unwrap().push(body);
                        if withhold_receipt.load(Ordering::SeqCst) {
                            (StatusCode::CREATED, Json(json!({})))
                        } else {
                            (StatusCode::CREATED, Json(json!({"chatId":chat,"id":"12345"})))
                        }
                    }
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1.0", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, graph).await.unwrap() });
        let key = crate::chat_delivery::tests::fixture_key();
        let connection = store
            .register_connection(
                &admin,
                NewConnection {
                    provider: "teams".into(),
                    label: "Teams graph fixture".into(),
                    team_id: None,
                    endpoint,
                    credential: Some("fixture-graph".into()),
                    operations: openemployee_domain::presets::Preset::Teams.operations(),
                },
                Some(&key),
            )
            .await
            .unwrap();
        store
            .configure_teams(
                &admin,
                connection.id,
                TeamsConfig {
                    tenant,
                    bot_app_id: Uuid::new_v4(),
                    service_url: "https://example.org/teams".into(),
                    jwks_endpoint: None,
                },
            )
            .await
            .unwrap();
        store
            .bind_teams_actor(
                &admin,
                connection.id,
                TeamsBinding {
                    object_id: requester_id,
                    employee_id: requester.id,
                },
            )
            .await
            .unwrap();
        store
            .route_teams(
                &admin,
                connection.id,
                TeamsRoute {
                    conversation: ORIGINAL_CHAT.into(),
                    seat_id: seat,
                },
            )
            .await
            .unwrap();
        store
            .bind_teams_result(
                &admin,
                connection.id,
                TeamsResultRoute {
                    object_id: requester_id,
                    sender_id: sender,
                    chat_id: PRIVATE_CHAT.into(),
                },
            )
            .await
            .unwrap();
        let mut tasks = Vec::new();
        for num in 0..6 {
            let id = store
                .intake_teams(TeamsIntake {
                    connection: connection.id,
                    tenant,
                    actor: requester_id,
                    event_id: format!("request-{num}"),
                    conversation: ORIGINAL_CHAT.into(),
                    text: "Send all drafts to the team thread.".into(),
                })
                .await
                .unwrap()
                .task_id;
            sqlx::query("UPDATE tasks SET state='waiting' WHERE id=$1")
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query(include_str!("../../store/src/tests/verified-report.sql"))
                .bind(id)
                .bind("private draft report")
                .execute(&pool)
                .await
                .unwrap();
            tasks.push(id);
        }
        let delivery = Delivery::new(Duration::from_secs(2)).unwrap();
        let share = "Your result is ready.";
        assert!(!delivery.step(&store, Some(&key)).await.unwrap());
        store
            .verify_outcome(&admin, tasks[0], 1, Some(share))
            .await
            .unwrap();
        assert!(!delivery.step(&store, Some(&key)).await.unwrap());
        assert!(posts.lock().unwrap().is_empty());
        extra_member.store(false, Ordering::SeqCst);
        store
            .verify_outcome(&admin, tasks[1], 1, Some(share))
            .await
            .unwrap();
        assert!(delivery.step(&store, Some(&key)).await.unwrap());
        withhold_receipt.store(true, Ordering::SeqCst);
        store
            .verify_outcome(&admin, tasks[2], 1, Some(share))
            .await
            .unwrap();
        assert!(delivery.step(&store, Some(&key)).await.unwrap());
        assert!(!delivery.step(&store, Some(&key)).await.unwrap());
        let states: Vec<String> =
            sqlx::query_scalar("SELECT state FROM teams_deliveries ORDER BY ready_at")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(states.iter().filter(|s| *s == "verified").count(), 1);
        assert_eq!(states.iter().filter(|s| *s == "uncertain").count(), 1);
        assert_eq!(states.iter().filter(|s| *s == "blocked").count(), 1);
        {
            let sent = posts.lock().unwrap();
            assert_eq!(sent.len(), 2);
            assert!(
                sent.iter()
                    .all(|body| body == &json!({"body":{"contentType":"text","content":share}}))
            );
        }
        let notification = |task| {
            crate::artifacts::delivery_tests::approved_notice(&store, &admin, task, connection.id)
        };
        extra_member.store(true, Ordering::SeqCst);
        notification(tasks[3]).await;
        assert!(!delivery.step(&store, Some(&key)).await.unwrap());
        extra_member.store(false, Ordering::SeqCst);
        notification(tasks[4]).await;
        assert!(delivery.step(&store, Some(&key)).await.unwrap());
        assert!(!delivery.step(&store, Some(&key)).await.unwrap());
        {
            let sent = posts.lock().unwrap();
            assert_eq!(sent.len(), 3);
            assert_eq!(
                sent[2],
                json!({"body":{"contentType":"text","content":format!(
                "A reviewed file is available. Sign in to view it: https://desk.example.org/?task={}",tasks[4])}})
            );
        }
        let pending = notification(tasks[5]).await;
        crate::backup::pause_restored(&mut pool.acquire().await.unwrap())
            .await
            .unwrap();
        assert!(!delivery.step(&store, Some(&key)).await.unwrap());
        let recovery = store.recovery_session(admin.id()).await.unwrap();
        let restored = store.authenticate(&recovery).await.unwrap();
        for (index, state) in [(3, "blocked"), (4, "uncertain"), (5, "blocked")] {
            let record = store.detail(&restored, tasks[index]).await.unwrap();
            let file = record.shared_file.unwrap();
            assert_eq!(file.notification.as_deref(), Some(state));
            if index == 5 {
                assert_eq!(file.id, pending);
            }
        }
        assert_eq!(posts.lock().unwrap().len(), 3);
        server.abort();
    }
}
