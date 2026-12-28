use super::*;
use chrono::Utc;
use ring::signature::{Ed25519KeyPair, KeyPair};

const APP: &str = "100000000000000001";
const GUILD: &str = "100000000000000002";
const COMMAND: &str = "100000000000000003";
const USER: &str = "100000000000000004";
const CHANNEL: &str = "100000000000000005";
const OTHER: &str = "100000000000000006";
const REQUEST: &str = "Check when the parcel arrives.";

fn interaction_id(ms: i64) -> String {
    ((ms - 1_420_070_400_000) << 22).to_string()
}

fn command() -> Value {
    json!({
        "version":1, "type":2, "application_id": APP, "guild_id": GUILD,
        "id":interaction_id(Utc::now().timestamp_millis()), "context":0, "channel_id":CHANNEL,
        "channel":{"id":CHANNEL,"type":0,"guild_id":GUILD,"name":"ignored room label"},
        "member":{"user":{"id":USER,"username":"ignored user name"},"pending":false},
        "authorizing_integration_owners":{"0":GUILD},"token":"fixture-interaction-token",
        "data":{"id":COMMAND, "guild_id":GUILD, "name":"openemployee","type":1,
          "options":[{"name":"request","type":3,"value":REQUEST}]}
    })
}

struct Fixture {
    store: Store,
    http: reqwest::Client,
    base: String,
    token: String,
    employee_token: String,
    route: Value,
    plan: Value,
    key: Ed25519KeyPair,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: sqlx::PgPool) -> Self {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let seed = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&seed.admin_token).await.unwrap();
        let employee = store
            .add_employee(&admin, "Requesting employee")
            .await
            .unwrap()
            .id;
        let employee_token = store.employee_session(&admin, employee).await.unwrap();
        let seat = seed.seats[0];
        let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
        store
            .set_requester(&admin, seat, employee, true)
            .await
            .unwrap();
        let router = crate::chat_setup::api::routes_with_client(None).with_state(store.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let key = Ed25519KeyPair::from_seed_unchecked(&[44; 32]).unwrap();
        let id = Uuid::new_v4();
        let plan = json!({"id":id,"team_id":team,"origin":"https://chat.example.org","label":"Operations",
             "application_id":APP,"guild_id":GUILD,"command_id":COMMAND,
             "public_key":hex::encode(key.public_key().as_ref())});
        let route = json!({"connection":id,"employee":employee,"seat":seat,"actor":USER,"conversation":CHANNEL});
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        Self {
            store,
            http,
            base,
            route,
            plan,
            key,
            employee_token,
            token: seed.admin_token,
            server,
        }
    }

    fn path(&self, path: &str) -> reqwest::RequestBuilder {
        self.http.post(format!("{}/chat-setup/{path}", self.base))
    }

    async fn setup(&self, path: &str, body: &Value) -> Value {
        self.path(path)
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn configure(&self) {
        let review = self.setup("discord/preview", &self.plan).await;
        let save = json!({"plan":self.plan,"digest":review["digest"]});
        assert_eq!(self.setup("discord", &save).await, review);
        assert_eq!(self.setup("discord", &save).await, review);
    }

    async fn link(&self) -> Value {
        let review = self.setup("intake/preview", &self.route).await;
        let save = json!({"route":self.route,"digest":review["digest"]});
        assert_eq!(self.setup("intake", &save).await["routed"], true);
        save
    }

    fn signed(&self, event: &Value, seconds: i64) -> reqwest::RequestBuilder {
        let body = serde_json::to_vec(event).unwrap();
        let mut signed = seconds.to_string().into_bytes();
        signed.extend_from_slice(&body);
        self.http
            .post(format!(
                "{}/ingress/discord/{}",
                self.base,
                self.plan["id"].as_str().unwrap()
            ))
            .header("x-signature-timestamp", seconds)
            .header(
                "x-signature-ed25519",
                hex::encode(self.key.sign(&signed).as_ref()),
            )
            .header("content-type", "application/json")
            .body(body)
    }

    async fn send(&self, event: &Value) -> Value {
        self.signed(event, Utc::now().timestamp())
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn discord_assignment_checks_real_signature_scope_and_durable_receipt(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    for (path, input) in [
        ("discord/preview", f.plan.clone()),
        ("discord", json!({"plan":f.plan,"digest":"bad"})),
    ] {
        let response = f
            .path(path)
            .bearer_auth(&f.employee_token)
            .json(&input)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    let mut invalid = f.plan.clone();
    invalid["public_key"] = json!("00".repeat(32));
    assert_eq!(
        f.path("discord/preview")
            .bearer_auth(&f.token)
            .json(&invalid)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let review = f.setup("discord/preview", &f.plan).await;
    invalid = f.plan.clone();
    invalid["guild_id"] = json!(OTHER);
    let old = json!({"plan":invalid,"digest":review["digest"]});
    assert_eq!(
        f.path("discord")
            .bearer_auth(&f.token)
            .json(&old)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    f.configure().await;
    let ping = json!({"type":1});
    assert_eq!(f.send(&ping).await, json!({"type":1}));
    let now = Utc::now().timestamp();
    for invalid in [
        f.signed(&ping, now - 301),
        f.signed(&ping, now + 301),
        f.signed(&ping, now).header("x-signature-timestamp", now),
        f.signed(&ping, now)
            .header("x-signature-ed25519", "duplicate"),
        f.signed(&ping, now).body("not signed"),
    ] {
        assert_eq!(
            invalid.send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let before = f.send(&command()).await;
    assert_eq!(before["data"]["flags"], 64);
    assert!(
        before["data"]["content"]
            .as_str()
            .unwrap()
            .contains("unavailable")
    );
    f.link().await;
    let message = command();
    let (first, second) = tokio::join!(f.send(&message), f.send(&message));
    assert_eq!(first, second);
    assert_eq!(
        first,
        json!({"type":4,"data":{"content":"Your task was received.","flags":64,
        "allowed_mentions":{"parse":[]}}})
    );
    let mut changed = message.clone();
    changed["data"]["options"][0]["value"] = json!("different request");
    assert_eq!(f.send(&changed).await, before);
    let tasks: Vec<(Value, Uuid, Uuid, String, String, String)> = sqlx::query_as(
        "SELECT t.input,t.requester_id,t.seat_id,r.thread_id,r.channel,r.external_actor
         FROM tasks t JOIN task_reply_routes r ON r.task_id=t.id JOIN intake i ON i.task_id=t.id
         WHERE i.provider='discord' AND r.connection_id=i.connection",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(tasks.len(), 1);
    let (input, employee, seat, event, channel, actor) = &tasks[0];
    assert_eq!(*input, json!({"source":"discord","request":REQUEST}));
    assert_eq!(json!(employee), f.route["employee"]);
    assert_eq!(json!(seat), f.route["seat"]);
    assert_eq!(json!(event), message["id"]);
    assert_eq!(channel, CHANNEL);
    assert_eq!(actor, USER);
    let admin = f.store.authenticate(&f.token).await.unwrap();
    f.store
        .set_requester(&admin, *seat, *employee, false)
        .await
        .unwrap();
    assert_eq!(f.send(&message).await, before);
    assert_eq!(f.send(&command()).await, before);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn signed_unrelated_context_never_supplies_a_request_or_an_actor(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    f.configure().await;
    f.link().await;
    let mut other = command();
    other["channel_id"] = json!(OTHER);
    other["channel"]["id"] = json!(OTHER);
    let unavailable = f.send(&other).await;
    assert!(
        unavailable["data"]["content"]
            .as_str()
            .unwrap()
            .contains("unavailable")
    );
    for (path, different) in [
        ("/application_id", json!(OTHER)),
        ("/guild_id", json!(OTHER)),
        ("/type", json!(3)),
        ("/type", json!(4)),
        ("/context", json!(1)),
        ("/channel/type", json!(1)),
        ("/channel/type", json!(11)),
        ("/channel/id", json!(OTHER)),
        ("/channel/guild_id", json!(OTHER)),
        (
            "/authorizing_integration_owners",
            json!({"0":GUILD,"1":USER}),
        ),
        ("/member/user/id", json!(OTHER)),
        ("/member/pending", json!(true)),
        ("/data/name", json!("approve")),
        ("/data/id", json!(OTHER)),
        ("/data/guild_id", json!(OTHER)),
        ("/data/options/0/name", json!("approve")),
        ("/data/options/0/type", json!(5)),
        ("/data/options/0/value", json!(" ")),
        ("/data/options/0/value", json!("fixture-interaction-token")),
        ("/data/options/0/value", json!("x".repeat(4097))),
        (
            "/id",
            json!(interaction_id(Utc::now().timestamp_millis() - 300_001)),
        ),
        (
            "/id",
            json!(interaction_id(Utc::now().timestamp_millis() + 30_000)),
        ),
    ] {
        let mut changed = command();
        *changed.pointer_mut(path).unwrap() = different;
        assert_eq!(f.send(&changed).await, unavailable, "{path}");
    }
    for field in ["bot", "system"] {
        let mut changed = command();
        changed["member"]["user"][field] = json!(true);
        assert_eq!(f.send(&changed).await, unavailable);
    }
    for field in ["user", "message"] {
        let mut changed = command();
        changed[field] = json!({"id":USER,"content":"other instructions"});
        assert_eq!(f.send(&changed).await, unavailable);
    }
    let mut changed = command();
    changed["data"]["resolved"] = json!({"users":{},"messages":{}});
    assert_eq!(f.send(&changed).await, unavailable);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM intake WHERE provider='discord'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn departure_and_reactivation_require_a_new_review_and_new_interaction(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    f.configure().await;
    let old = f.link().await;
    let employee: Uuid = serde_json::from_value(f.route["employee"].clone()).unwrap();
    let seat: Uuid = serde_json::from_value(f.route["seat"].clone()).unwrap();
    let earlier = command();
    for enabled in [false, true] {
        sqlx::query("UPDATE principals SET enabled=$1 WHERE id=$2")
            .bind(enabled)
            .bind(employee)
            .execute(&pool)
            .await
            .unwrap();
    }
    let admin = f.store.authenticate(&f.token).await.unwrap();
    f.store
        .set_requester(&admin, seat, employee, true)
        .await
        .unwrap();
    let unlinked = f.send(&earlier).await;
    assert!(
        unlinked["data"]["content"]
            .as_str()
            .unwrap()
            .contains("unavailable")
    );
    assert_eq!(
        f.path("intake")
            .bearer_auth(&f.token)
            .json(&old)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    f.link().await;
    assert_eq!(f.send(&earlier).await, unlinked);
    let mut redirected = f.route.clone();
    redirected["conversation"] = json!(OTHER);
    assert_eq!(
        f.path("intake/preview")
            .bearer_auth(&f.token)
            .json(&redirected)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        f.send(&command()).await["data"]["content"],
        "Your task was received."
    );
    let connection: Uuid = serde_json::from_value(f.plan["id"].clone()).unwrap();
    f.store
        .revoke(
            &admin,
            openemployee_store::Revocable::Connection,
            connection,
        )
        .await
        .unwrap();
    assert_eq!(
        f.signed(&command(), Utc::now().timestamp())
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM intake WHERE provider='discord'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}
