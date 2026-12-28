use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::Utc;
use reqwest::{Client, RequestBuilder};
use ring::{
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use rsa::{PrivateKey, pkcs1::EncodeRsaPrivateKey, pkcs8::EncodePublicKey};
use sqlx::PgPool;
use std::sync::OnceLock;

const CHAT: &str = "CT_1847392056173920481_748291635";
const EXT: &str = "2305843009213696807";
const ORG: &str = "5432100";
const USER: &str = "49007891";

fn signing() -> &'static (RsaKeyPair, String) {
    static KEY: OnceLock<(RsaKeyPair, String)> = OnceLock::new();
    KEY.get_or_init(|| {
        let private = PrivateKey::new(&mut rand::rngs::SysRng, 2048).unwrap();
        let public = STANDARD.encode(
            private
                .to_public_key()
                .to_public_key_der()
                .unwrap()
                .as_bytes(),
        );
        (
            RsaKeyPair::from_der(private.to_pkcs1_der().unwrap().as_bytes()).unwrap(),
            public,
        )
    })
}

fn command(sequence: i64) -> Value {
    json!({"name":"openemployee","type":"command","handler":{"type":"execution_handler"},
        "timestamp":Utc::now().timestamp_millis()+sequence,
        "response_url":format!("https://cliq.zoho.com/v2/extensions/{EXT}/responses/172028241054156952069070{sequence:02}"),
        "params":{"environment":{"data_center":"US"},"access":{"user_id":USER,"chat_id":CHAT,"user_agent":"ignored"},
            "user":{"id":USER,"organization_id":ORG,"email":"ignore@example.org","admin":true},
            "chat":{"id":CHAT,"type":"channel","title":"no routing by title"},
            "mentions":[],"selections":[],"options":{},"arguments":"Check the shipping date."}})
}

struct Fixture {
    store: Store,
    admin: String,
    employee: Uuid,
    seat: Uuid,
    connection: Uuid,
    root: String,
    http: Client,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: PgPool) -> Self {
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
        let root = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let connection = Uuid::new_v4();
        let http = Client::builder().no_proxy().build().unwrap();
        let f = Self {
            store,
            admin: seed.admin_token,
            employee,
            seat,
            connection,
            root,
            http,
            server,
        };
        let mut plan = json!({"id":connection,"team_id":team,"label":"Shipping","origin":"https://desk.example.org",
            "organization_id":ORG,"extension_id":EXT,"chat_id":CHAT,"public_key":signing().1});
        let member = f.store.employee_session(&who, employee).await.unwrap();
        assert_eq!(
            f.http
                .post(format!("{}/chat-setup/zoho-cliq/preview", f.root))
                .bearer_auth(member)
                .json(&plan)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        let preview = f.setup("zoho-cliq/preview", &plan).await;
        let save = json!({"plan":plan,"digest":preview["digest"]});
        plan["extension_id"] = json!("92047000001");
        assert_eq!(
            f.post(
                "zoho-cliq",
                &json!({"plan":plan,"digest":preview["digest"]})
            )
            .send()
            .await
            .unwrap()
            .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(f.setup("zoho-cliq", &save).await, preview);
        assert_eq!(f.setup("zoho-cliq", &save).await, preview);
        f
    }
    fn post(&self, path: &str, data: &Value) -> RequestBuilder {
        self.http
            .post(format!("{}/chat-setup/{path}", self.root))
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
        let route = json!({"connection":self.connection,"actor":USER,"conversation":CHAT,"employee":self.employee,"seat":self.seat});
        let preview = self.setup("intake/preview", &route).await;
        let body = json!({"route":route,"digest":preview["digest"]});
        assert_eq!(self.setup("intake", &body).await["routed"], true);
        body
    }
    fn signed(&self, event: &Value) -> RequestBuilder {
        let bytes = serde_json::to_vec(event).unwrap();
        let mut signature = vec![0; 256];
        signing()
            .0
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                &bytes,
                &mut signature,
            )
            .unwrap();
        self.http
            .post(format!(
                "{}/ingress/zoho-cliq/{}",
                self.root, self.connection
            ))
            .header("X-Cliq-Signature", STANDARD.encode(signature))
            .header("content-type", "application/json")
            .body(bytes)
    }
    async fn send(&self, event: &Value, expected: StatusCode) {
        let response = self.signed(event).send().await.unwrap();
        assert_eq!(response.status(), expected);
        assert_eq!(response.headers()["cache-control"], "private, no-store");
        assert_eq!(response.json::<Value>().await.unwrap(), json!({}));
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn cliq_signed_command_rechecks_context_and_consumes_each_execution(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let old = command(1);
    f.send(&old, StatusCode::OK).await;
    f.link().await;
    f.send(&old, StatusCode::OK).await;
    let event = command(2);
    let mut altered = serde_json::to_vec(&event).unwrap();
    altered.push(b' ');
    for invalid in [
        f.signed(&event).body(altered),
        f.signed(&event).header("x-cliq-signature", "duplicate"),
        f.http
            .post(format!("{}/ingress/zoho-cliq/{}", f.root, f.connection))
            .json(&event),
    ] {
        assert_eq!(
            invalid.send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }
    for (path, value) in [
        ("/name", json!("anothercommand")),
        ("/type", json!("message")),
        ("/handler/type", json!("suggestion_handler")),
        ("/params/access/user_id", json!("12345")),
        ("/params/access/chat_id", json!("CT_123_45")),
        ("/params/user/id", json!("12345")),
        ("/params/user/organization_id", json!("12345")),
        ("/params/chat/type", json!("thread")),
        ("/params/chat/id", json!("CT_123_45")),
        ("/params/environment/data_center", json!("EU")),
        ("/params/arguments", json!(" ")),
        ("/params/mentions", json!([{"id":USER}])),
        (
            "/response_url",
            json!("https://cliq.zoho.com/v2/extensions/5432/responses/172028241054156952069070"),
        ),
        (
            "/response_url",
            json!("https://another.example.org/redirect"),
        ),
    ] {
        let mut bad = event.clone();
        *bad.pointer_mut(path).unwrap() = value;
        f.send(&bad, StatusCode::BAD_REQUEST).await;
    }
    let mut missing = event.clone();
    missing["params"].as_object_mut().unwrap().remove("user");
    f.send(&missing, StatusCode::BAD_REQUEST).await;
    let mut attachment = event.clone();
    attachment["params"]["attachments"] = json!([{"url": "https://example.org/file"}]);
    f.send(&attachment, StatusCode::BAD_REQUEST).await;
    let mut nested = event.clone();
    nested["params"]["chat"]["parent_resource"] = json!({"id": CHAT});
    f.send(&nested, StatusCode::BAD_REQUEST).await;
    tokio::join!(
        f.send(&event, StatusCode::OK),
        f.send(&event, StatusCode::OK)
    );
    let mut collision = command(3);
    collision["timestamp"] = event["timestamp"].clone();
    collision["params"]["arguments"] = json!("Conflicting request");
    f.send(&collision, StatusCode::OK).await;
    let mut retry = event.clone();
    retry["timestamp"] = json!(Utc::now().timestamp_millis() + 4);
    f.send(&retry, StatusCode::OK).await;
    let replay = f.signed(&event).build().unwrap();
    Store::from_pool(pool.clone())
        .await
        .unwrap()
        .cliq_invocation(
            f.connection,
            replay.headers()["x-cliq-signature"].to_str().unwrap(),
            replay.body().unwrap().as_bytes().unwrap(),
        )
        .await
        .unwrap();
    let rows:Vec<(Uuid,Uuid,Value,String,String,String)>=sqlx::query_as(
        "SELECT t.requester_id,t.seat_id,t.input,r.external_actor,r.channel,r.thread_id FROM tasks t
         JOIN task_reply_routes r ON r.task_id=t.id WHERE r.provider='zoho_cliq' AND r.connection_id=$1"
    ).bind(f.connection).fetch_all(&pool).await.unwrap();
    assert_eq!(
        rows,
        vec![(
            f.employee,
            f.seat,
            json!({"source":"zoho_cliq","request":"Check the shipping date."}),
            USER.into(),
            CHAT.into(),
            openemployee_domain::sha256(event["response_url"].as_str().unwrap().as_bytes())
        )]
    );
    let who = f.store.authenticate(&f.admin).await.unwrap();
    let detail = serde_json::to_string(
        &f.store
            .detail(
                &who,
                sqlx::query_scalar("SELECT task_id FROM intake WHERE provider='zoho_cliq'")
                    .fetch_one(&pool)
                    .await
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(!detail.contains("ignore@example.org") && !detail.contains("/responses/"));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn cliq_withdrawal_prevents_old_commands_and_requires_new_employee_review(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let who = f.store.authenticate(&f.admin).await.unwrap();
    let old = f.link().await;
    let mut alternate = old["route"].clone();
    alternate["conversation"] = json!("CT_4356_432");
    assert_eq!(
        f.post("intake/preview", &alternate)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut stale = command(1);
    stale["timestamp"] = json!(Utc::now().timestamp_millis() - 130000);
    f.send(&stale, StatusCode::OK).await;
    let mut future = command(7);
    future["timestamp"] = json!(Utc::now().timestamp_millis() + 30000);
    f.send(&future, StatusCode::OK).await;
    let mut other = command(8);
    other["params"]["access"]["user_id"] = json!("93380937");
    other["params"]["user"]["id"] = json!("93380937");
    f.send(&other, StatusCode::OK).await;
    f.store
        .set_requester(&who, f.seat, f.employee, false)
        .await
        .unwrap();
    let denied = command(2);
    f.send(&denied, StatusCode::OK).await;
    f.store
        .set_requester(&who, f.seat, f.employee, true)
        .await
        .unwrap();
    f.send(&denied, StatusCode::OK).await;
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
    f.send(&command(3), StatusCode::OK).await;
    let count = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM intake WHERE provider='zoho_cliq'")
            .fetch_one(&pool)
    };
    assert_eq!(count().await.unwrap(), 0);
    f.link().await;
    f.send(&command(4), StatusCode::OK).await;
    f.store
        .revoke(
            &who,
            openemployee_store::Revocable::Connection,
            f.connection,
        )
        .await
        .unwrap();
    f.send(&command(5), StatusCode::UNAUTHORIZED).await;
    assert_eq!(count().await.unwrap(), 1);
}
