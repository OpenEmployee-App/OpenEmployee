use super::*;
use chrono::Utc;
use reqwest::{Client, RequestBuilder};
use sqlx::PgPool;
use uuid::Uuid;

const ROOM: &str = "!operations:example.org";
const ACTOR: &str = "@casey:example.org";
const REQUEST: &str = "Check the carrier update.";

struct Fixture {
    store: Store,
    admin: String,
    member: String,
    actor: Uuid,
    seat: Uuid,
    connection: Uuid,
    token: String,
    root: String,
    server: tokio::task::JoinHandle<()>,
    http: Client,
    plan: Value,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: PgPool) -> Self {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let demo = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&demo.admin_token).await.unwrap();
        let seat = demo.seats[0];
        let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
        let actor = store.add_employee(&admin, "Casey").await.unwrap().id;
        let member = store.employee_session(&admin, actor).await.unwrap();
        store
            .set_requester(&admin, seat, actor, true)
            .await
            .unwrap();
        let router = crate::chat_setup::api::routes_with_client(None).with_state(store.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let connection = Uuid::new_v4();
        let token = hex::encode(openemployee_store::Keyring::generate().as_ref());
        let plan = json!({"id":connection,"team_id":team,"label":"Delivery team","room_id":ROOM,
            "receiver":{"server_name":"example.org","service_id":"queue","sender_localpart":"_oe_queue",
            "service_url":"https://desk.example.org/api/v1/ingress/matrix/queue",
            "receiver_sha256":openemployee_domain::sha256(token.as_bytes())}});
        Self {
            store,
            admin: demo.admin_token,
            member,
            actor,
            seat,
            connection,
            token,
            root,
            server,
            plan,
            http: Client::builder().no_proxy().build().unwrap(),
        }
    }
    fn post(&self, path: &str, body: &Value) -> RequestBuilder {
        self.http
            .post(format!("{}/chat-setup/{path}", self.root))
            .bearer_auth(&self.admin)
            .json(body)
    }
    async fn setup(&self, path: &str, body: &Value) -> Value {
        self.post(path, body)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }
    fn route(&self) -> Value {
        json!({"connection":self.connection,"actor":ACTOR,"employee":self.actor,"seat":self.seat,"conversation":ROOM})
    }
    async fn configure(&self) {
        let preview = self.setup("matrix/preview", &self.plan).await;
        let body = json!({"plan":self.plan,"digest":preview["digest"]});
        assert_eq!(self.setup("matrix", &body).await, preview);
        assert_eq!(self.setup("matrix", &body).await, preview);
    }
    async fn link(&self) -> Value {
        let route = self.route();
        let preview = self.setup("intake/preview", &route).await;
        let save = json!({"route":route,"digest":preview["digest"]});
        assert_eq!(self.setup("intake", &save).await["linked"], true);
        save
    }
    fn endpoint(&self) -> String {
        format!("{}/ingress/matrix/queue/_matrix/app/v1", self.root)
    }
    fn put(&self, id: &str, events: &[Value]) -> RequestBuilder {
        self.http
            .put(format!("{}/transactions/{id}", self.endpoint()))
            .bearer_auth(&self.token)
            .json(&json!({"events":events}))
    }
    async fn send(&self, id: &str, events: &[Value]) {
        let response = self
            .put(id, events)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(response.headers()["cache-control"], "private, no-store");
        assert_eq!(response.json::<Value>().await.unwrap(), json!({}));
    }
}

fn command(id: &str) -> Value {
    json!({"type":"m.room.message","room_id":ROOM,"event_id":format!("${id}"),
        "sender":ACTOR,"origin_server_ts":Utc::now().timestamp_millis(),
        "unsigned":{"age":1},"content":{"msgtype":"m.text","body":format!("!openemployee {REQUEST}")}})
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn matrix_batch_does_not_acknowledge_or_keep_partial_work(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    f.configure().await;
    f.link().await;
    // Fail the second event after the first task and receipt were staged.
    sqlx::query(
        "ALTER TABLE matrix_command_events ADD CONSTRAINT fail_second CHECK(event_id <> '$stop')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let events = [command("first"), command("stop")];
    assert_eq!(
        f.put("retry", &events).send().await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let counts = || {
        sqlx::query_as::<_, (i64, i64, i64, i64)>(
            "SELECT (SELECT count(*) FROM matrix_transactions),
                (SELECT count(*) FROM matrix_command_events),
                (SELECT count(*) FROM intake WHERE provider='matrix'),
                (SELECT count(*) FROM tasks WHERE input->>'source'='matrix')",
        )
        .fetch_one(&pool)
    };
    assert_eq!(counts().await.unwrap(), (0, 0, 0, 0));
    sqlx::query("ALTER TABLE matrix_command_events DROP CONSTRAINT fail_second")
        .execute(&pool)
        .await
        .unwrap();
    f.send("retry", &events).await;
    assert_eq!(counts().await.unwrap(), (1, 2, 2, 2));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn matrix_transactions_bind_the_homeserver_room_employee_and_event(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let member = f
        .http
        .post(format!("{}/chat-setup/matrix/preview", f.root))
        .bearer_auth(&f.member)
        .json(&f.plan)
        .send()
        .await
        .unwrap();
    assert_eq!(member.status(), StatusCode::FORBIDDEN);
    let preview = f.setup("matrix/preview", &f.plan).await;
    let mut changed = f.plan.clone();
    changed["room_id"] = json!("!another:example.org");
    let stale = json!({"plan":changed,"digest":preview["digest"]});
    assert_eq!(
        f.post("matrix", &stale).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    f.configure().await;
    for (field, value) in [
        ("conversation", "!another:example.org"),
        ("actor", "@casey:external.org"),
        ("actor", "@_oe_queue:example.org"),
    ] {
        let mut route = f.route();
        route[field] = json!(value);
        assert_eq!(
            f.post("intake/preview", &route)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let ping = || {
        f.http
            .post(format!("{}/ping", f.endpoint()))
            .json(&json!({"transaction_id":"t0"}))
    };
    for request in [
        ping(),
        ping().bearer_auth("f".repeat(64)),
        ping().query(&[("access_token", &f.token)]),
        ping()
            .bearer_auth(&f.token)
            .query(&[("access_token", "mismatch")]),
        ping().bearer_auth(&f.token).bearer_auth(&f.token),
    ] {
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            response.json::<Value>().await.unwrap()["errcode"],
            "M_FORBIDDEN"
        );
    }
    assert_eq!(
        ping()
            .bearer_auth(&f.token)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        json!({})
    );
    let before = command("before");
    f.send("before", std::slice::from_ref(&before)).await;
    f.link().await;
    let first = command("one");
    let second = command("two");
    let batch = [before, first.clone(), second.clone(), first.clone()];
    tokio::join!(
        f.send("one", &batch),
        f.send("one", &batch),
        f.send("retry", std::slice::from_ref(&second))
    );
    let mut older = batch.clone();
    older[1]["unsigned"]["age"] = json!(600);
    older[2].as_object_mut().unwrap().remove("unsigned");
    f.send("one", &older).await;
    assert_eq!(
        f.put("one", &[command("changed")])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let rows: Vec<(Uuid, Uuid, Value, String, String, String)> = sqlx::query_as(
        "SELECT t.requester_id,t.seat_id,t.input,r.external_actor,r.channel,r.thread_id
         FROM tasks t JOIN task_reply_routes r ON r.task_id=t.id
         WHERE r.provider='matrix' AND r.connection_id=$1 ORDER BY r.thread_id",
    )
    .bind(f.connection)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    for ((employee, seat, input, actor, room, event), expected) in
        rows.into_iter().zip(["$one", "$two"])
    {
        assert_eq!((employee, seat), (f.actor, f.seat));
        assert_eq!(input, json!({"source":"matrix","request":REQUEST}));
        assert_eq!(
            (actor.as_str(), room.as_str(), event.as_str()),
            (ACTOR, ROOM, expected)
        );
    }
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    restarted
        .matrix_delivery(
            "queue",
            &f.token,
            Some("one"),
            &serde_json::to_vec(&json!({"events":batch})).unwrap(),
        )
        .await
        .unwrap();
    let admin = restarted.authenticate(&f.admin).await.unwrap();
    let listing = serde_json::to_string(&restarted.chat_apps(&admin).await.unwrap()).unwrap();
    assert!(!listing.contains(&f.token) && !listing.contains("receiver_sha256"));
    restarted
        .revoke(
            &admin,
            openemployee_store::Revocable::Connection,
            f.connection,
        )
        .await
        .unwrap();
    assert_eq!(
        f.put("revoked", &[command("late")])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM intake WHERE provider='matrix'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        2
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn matrix_skips_ambient_content_and_does_not_replay_after_new_authority(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    f.configure().await;
    let saved = f.link().await;
    let mut events = Vec::new();
    for (index, (key, different)) in [
        ("type", json!("m.room.encrypted")),
        ("state_key", json!("")),
        ("state_key", Value::Null),
        ("room_id", json!("!other:example.org")),
        ("sender", json!("@casey:external.org")),
        ("sender", json!("@colleague:example.org")),
        ("sender", json!("@_oe_queue:example.org")),
        (
            "origin_server_ts",
            json!(Utc::now().timestamp_millis() - 400_000),
        ),
        (
            "origin_server_ts",
            json!(Utc::now().timestamp_millis() + 60_000),
        ),
        ("unsigned", json!({"redacted_because":{"sender":ACTOR}})),
    ]
    .into_iter()
    .enumerate()
    {
        let mut event = command(&format!("ambient-{index}"));
        event[key] = different;
        events.push(event);
    }
    for (index, (key, different)) in [
        ("body", json!("Please !openemployee look this up")),
        ("body", json!("!openemployee   ")),
        ("body", json!(format!("!openemployee {}", f.token))),
        ("msgtype", json!("m.notice")),
        ("formatted_body", json!("unrelated markup")),
        ("m.new_content", json!({})),
        (
            "m.relates_to",
            json!({"m.in_reply_to":{"event_id":"$original"}}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut event = command(&format!("content-{index}"));
        event["content"][key] = different;
        events.push(event);
    }
    f.send("ignored", &events).await;
    let admin = f.store.authenticate(&f.admin).await.unwrap();
    f.store
        .set_requester(&admin, f.seat, f.actor, false)
        .await
        .unwrap();
    let denied = command("denied");
    f.send("denied", std::slice::from_ref(&denied)).await;
    f.store
        .set_requester(&admin, f.seat, f.actor, true)
        .await
        .unwrap();
    f.send("new-transaction", std::slice::from_ref(&denied))
        .await;
    for enabled in [false, true] {
        sqlx::query("UPDATE principals SET enabled=$1 WHERE id=$2")
            .bind(enabled)
            .bind(f.actor)
            .execute(&pool)
            .await
            .unwrap();
    }
    f.store
        .set_requester(&admin, f.seat, f.actor, true)
        .await
        .unwrap();
    f.send("after-reactivation", &[command("reactivated")])
        .await;
    assert_eq!(
        f.post("intake", &saved).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM intake WHERE provider='matrix'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    f.link().await;
    f.send("fresh", &[command("fresh")]).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM intake WHERE provider='matrix'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}
