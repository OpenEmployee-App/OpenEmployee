use super::*;
use chrono::{SecondsFormat, Utc};
use reqwest::{Client, RequestBuilder};
use sqlx::PgPool;

const CHANNEL: &str = "OperationsRoom7";
const USER: &str = "CaseyEmployee7";
const POST_AS: &str = "WebhookAccount7";
const SITE: &str = "https://chat.example.org:8443";

struct Fixture {
    store: Store,
    admin: String,
    employee: Uuid,
    seat: Uuid,
    connection: Uuid,
    token: String,
    url: String,
    http: Client,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn start(pool: PgPool) -> Self {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let seed = store.seed_fixture().await.unwrap();
        let who = store.authenticate(&seed.admin_token).await.unwrap();
        let employee = store.add_employee(&who, "Casey").await.unwrap().id;
        let seat = seed.seats[0];
        let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
        store
            .set_requester(&who, seat, employee, true)
            .await
            .unwrap();
        let router = crate::chat_setup::api::routes_with_client(None).with_state(store.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let connection = Uuid::new_v4();
        let token = hex::encode(openemployee_store::Keyring::generate().as_ref());
        let http = Client::builder().no_proxy().build().unwrap();
        let f = Self {
            store,
            admin: seed.admin_token,
            employee,
            seat,
            connection,
            token,
            url,
            http,
            server,
        };
        let mut plan = json!({"id":connection,"team_id":team,"label":"Operations","origin":"https://desk.example.org",
            "server_origin":SITE,"channel_id":CHANNEL,"post_as_id":POST_AS,
            "token_sha256":openemployee_domain::sha256(f.token.as_bytes())});
        let user = f.store.employee_session(&who, employee).await.unwrap();
        assert_eq!(
            f.http
                .post(format!("{}/chat-setup/rocket-chat/preview", f.url))
                .bearer_auth(user)
                .json(&plan)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        let preview = f.setup("rocket-chat/preview", &plan).await;
        assert_eq!(
            preview["review"]["audience"],
            format!("https://desk.example.org/api/v1/ingress/rocket-chat/{connection}")
        );
        let save = json!({"plan":plan,"digest":preview["digest"]});
        plan["channel_id"] = json!("DifferentChannel");
        assert_eq!(
            f.post(
                "rocket-chat",
                &json!({"plan":plan,"digest":preview["digest"]})
            )
            .send()
            .await
            .unwrap()
            .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(f.setup("rocket-chat", &save).await, preview);
        assert_eq!(f.setup("rocket-chat", &save).await, preview);
        let listing = serde_json::to_string(&f.store.chat_apps(&who).await.unwrap()).unwrap();
        assert!(!listing.contains(&f.token) && !listing.contains("token_sha256"));
        f
    }
    fn post(&self, path: &str, data: &Value) -> RequestBuilder {
        self.http
            .post(format!("{}/chat-setup/{path}", self.url))
            .bearer_auth(&self.admin)
            .json(data)
    }
    async fn setup(&self, path: &str, data: &Value) -> Value {
        self.post(path, data)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }
    async fn link(&self) -> Value {
        let route = json!({"connection":self.connection,"actor":USER,"conversation":CHANNEL,"employee":self.employee,"seat":self.seat});
        for (key, value) in [("actor", POST_AS), ("conversation", "DifferentChannel")] {
            let mut bad = route.clone();
            bad[key] = json!(value);
            assert_eq!(
                self.post("intake/preview", &bad)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );
        }
        let preview = self.setup("intake/preview", &route).await;
        let body = json!({"route":route,"digest":preview["digest"]});
        assert_eq!(self.setup("intake", &body).await["routed"], true);
        body
    }
    fn command(&self, id: &str) -> Value {
        json!({"siteUrl":SITE,"channel_id":CHANNEL,"channel_name":"dispatch","user_id":USER,"user_name":"casey",
            "message_id":id,"trigger_word":"!openemployee","text":"!openemployee Confirm the delivery.",
            "token":self.token,"bot":false,"timestamp":Utc::now().to_rfc3339_opts(SecondsFormat::Millis,true)})
    }
    async fn deliver(&self, event: &Value, expected: StatusCode) {
        let response = self
            .http
            .post(format!(
                "{}/ingress/rocket-chat/{}",
                self.url, self.connection
            ))
            .json(event)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        assert_eq!(response.headers()["cache-control"], "private, no-store");
        assert_eq!(response.json::<Value>().await.unwrap(), json!({}));
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn rocket_chat_delivery_is_silent_scoped_and_durable(pool: PgPool) {
    let f = Fixture::start(pool.clone()).await;
    let before = f.command("BeforeApproval");
    f.deliver(&before, StatusCode::OK).await;
    f.link().await;
    f.deliver(&before, StatusCode::OK).await;
    let event = f.command("ParcelRequest01");
    let mut wrong = event.clone();
    wrong["token"] = json!("f".repeat(64));
    f.deliver(&wrong, StatusCode::FORBIDDEN).await;
    tokio::join!(
        f.deliver(&event, StatusCode::OK),
        f.deliver(&event, StatusCode::OK)
    );
    let mut changed = event.clone();
    changed["text"] = json!("!openemployee Unrelated replacement");
    f.deliver(&changed, StatusCode::OK).await;
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    restarted
        .rocket_chat_message(f.connection, &serde_json::to_vec(&event).unwrap())
        .await
        .unwrap();
    let rows:Vec<(Uuid,Uuid,Value,String,String,String)>=sqlx::query_as(
        "SELECT t.requester_id,t.seat_id,t.input,r.external_actor,r.channel,r.thread_id FROM tasks t
         JOIN task_reply_routes r ON r.task_id=t.id WHERE r.provider='rocket_chat' AND r.connection_id=$1"
    ).bind(f.connection).fetch_all(&pool).await.unwrap();
    assert_eq!(
        rows,
        vec![(
            f.employee,
            f.seat,
            json!({"source":"rocket_chat","request":"Confirm the delivery."}),
            USER.into(),
            CHANNEL.into(),
            "ParcelRequest01".into()
        )]
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn rocket_chat_withdrawal_and_unrelated_messages_grant_no_work(pool: PgPool) {
    let f = Fixture::start(pool.clone()).await;
    let old = f.link().await;
    let who = f.store.authenticate(&f.admin).await.unwrap();
    for (i, (key, value)) in [
        ("siteUrl", json!("https://chat.example.org")),
        ("channel_id", json!("OtherChannel")),
        ("user_id", json!("OtherPerson01")),
        ("user_id", json!(POST_AS)),
        ("bot", json!(true)),
        ("isEdited", json!(true)),
        ("tmid", json!("Thread12345")),
        ("alias", json!("Other")),
        ("trigger_word", json!("other")),
        ("text", json!("please !openemployee do this")),
        ("text", json!(format!("!openemployee {}", f.token))),
        (
            "timestamp",
            json!(Utc::now() - chrono::Duration::minutes(6)),
        ),
        (
            "timestamp",
            json!(Utc::now() + chrono::Duration::seconds(20)),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut body = f.command(&format!("Callback{i}"));
        body[key] = value;
        f.deliver(&body, StatusCode::OK).await;
    }
    let mut nested = f.command("Attachment7");
    nested["message"] = json!({"user_id":USER});
    f.deliver(&nested, StatusCode::BAD_REQUEST).await;
    f.store
        .set_requester(&who, f.seat, f.employee, false)
        .await
        .unwrap();
    let revoked = f.command("Revoked1");
    f.deliver(&revoked, StatusCode::OK).await;
    f.store
        .set_requester(&who, f.seat, f.employee, true)
        .await
        .unwrap();
    f.deliver(&revoked, StatusCode::OK).await;
    for enabled in [false, true] {
        sqlx::query("UPDATE principals SET enabled=$1 WHERE id=$2")
            .bind(enabled)
            .bind(f.employee)
            .execute(&pool)
            .await
            .unwrap();
    }
    f.store
        .set_requester(&who, f.seat, f.employee, true)
        .await
        .unwrap();
    assert_eq!(
        f.post("intake", &old).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    f.deliver(&f.command("Returned01"), StatusCode::OK).await;
    let count = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM intake WHERE provider='rocket_chat'")
            .fetch_one(&pool)
    };
    assert_eq!(count().await.unwrap(), 0);
    f.link().await;
    f.deliver(&f.command("FreshCommand"), StatusCode::OK).await;
    f.store
        .revoke(
            &who,
            openemployee_store::Revocable::Connection,
            f.connection,
        )
        .await
        .unwrap();
    f.deliver(&f.command("LateMessage"), StatusCode::FORBIDDEN)
        .await;
    assert_eq!(count().await.unwrap(), 1);
}
