use super::*;
use crate::api::CredentialKey;
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::IntoResponse,
};
use openemployee_store::chat_routing::Route;
use serde_json::{Value, json};
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

const BOT: &str = "b1234567890123456789012345";
const PERSON: &str = "u1234567890123456789012345";
const TEAM: &str = "t1234567890123456789012345";
const CHANNEL: &str = "d1234567890123456789012345";
const TOKEN: &str = "only-the-fixture-bot";

async fn serve(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    (
        format!("http://{}", listener.local_addr().unwrap()),
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
    )
}

#[derive(Default)]
struct Remote {
    posts: Vec<Value>,
    problem: &'static str,
    reads: usize,
    opens: usize,
    unexpected: bool,
}
fn post(n: usize, at: i64) -> Value {
    json!({"id":format!("{n:026}"),"create_at":at,"edit_at":0,"delete_at":0,
        "channel_id":CHANNEL,"user_id":PERSON,"root_id":"","original_id":"","type":"",
        "file_ids":[],"message":format!("Request {n}"),"props":{},"private_note":"never task input"})
}

async fn vendor(
    State(state): State<Arc<Mutex<Remote>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    assert_eq!(headers[header::AUTHORIZATION], format!("Bearer {TOKEN}"));
    let mut remote = state.lock().unwrap();
    let issue = remote.problem;
    let path = uri.path();
    remote.reads += 1;
    let result = match (method, path) {
        (Method::GET, "/api/v4/users/me") => {
            json!({"id":BOT,"delete_at":0,"roles":"system_user","is_bot":issue!="bad-bot"})
        }
        (Method::GET, p) if p == format!("/api/v4/users/{PERSON}") => {
            json!({"id":PERSON,"roles":"system_user","is_bot":issue=="machine","delete_at":if issue=="disabled"{1}else{0}})
        }
        (Method::GET, p) if p == format!("/api/v4/teams/{TEAM}") => {
            json!({"id":TEAM,"delete_at":0})
        }
        (Method::POST, p) if p == format!("/api/v4/teams/{TEAM}/members/ids") => {
            let request: Vec<String> = serde_json::from_slice(&body).unwrap();
            assert!(request == [BOT] || request == [BOT, PERSON]);
            let mut people =
                vec![json!({"team_id":TEAM,"user_id":BOT,"delete_at":0,"scheme_guest":false})];
            if request.len() == 2 && issue != "departed" {
                people.push(json!({"team_id":TEAM,"user_id":PERSON,"delete_at":-1,"scheme_guest":false,"roles":""}));
            }
            json!(people)
        }
        (Method::GET, p) if p == format!("/api/v4/channels/{CHANNEL}") => {
            json!({"id":CHANNEL,"type":if issue=="group"{"G"}else{"D"},"team_id":"","name":format!("{BOT}__{PERSON}"),
                "delete_at":0,"shared":issue=="federated"})
        }
        (Method::GET, p) if p == format!("/api/v4/channels/{CHANNEL}/members") => {
            let mut members = vec![
                json!({"user_id":PERSON,"channel_id":CHANNEL,"scheme_guest":false}),
                json!({"user_id":BOT,"channel_id":CHANNEL,"scheme_guest":false}),
            ];
            if issue == "third" || issue == "lost-audience" && remote.opens > 0 {
                members.push(json!({"user_id":"other","channel_id":CHANNEL,"scheme_guest":false}));
            }
            json!(members)
        }
        (Method::GET, p) if p == format!("/api/v4/channels/{CHANNEL}/posts") => {
            if issue == "throttle" {
                return StatusCode::TOO_MANY_REQUESTS.into_response();
            }
            let page = uri
                .query()
                .unwrap()
                .split('&')
                .next()
                .unwrap()
                .strip_prefix("page=")
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let mut order = Vec::new();
            let mut posts = json!({});
            for post in remote.posts.iter().skip(100 * page).take(100) {
                let id = post["id"].as_str().unwrap();
                order.push(id);
                posts[id] = post.clone();
            }
            if issue == "incomplete" {
                posts = json!({});
            }
            json!({"order":order,"posts":posts,"prev_post_id":if (page+1)*100<remote.posts.len(){"older"}else{""},
                "first_inaccessible_post_time":if issue=="gap"{i64::MAX}else{0}})
        }
        (Method::GET, p) if p.starts_with("/api/v4/posts/") => {
            remote.opens += 1;
            let mut result = remote
                .posts
                .iter()
                .find(|r| r["id"] == p.rsplit('/').next().unwrap())
                .unwrap()
                .clone();
            if issue == "changed" {
                result["message"] = json!("Edited after the list");
            }
            if issue == "wrong-actor" {
                result["user_id"] = json!("another");
            }
            result
        }
        _ => {
            remote.unexpected = true;
            return StatusCode::BAD_REQUEST.into_response();
        }
    };
    Json(result).into_response()
}

struct Site {
    store: Store,
    key: Arc<Keyring>,
    provider: Provider,
    remote: Arc<Mutex<Remote>>,
    vendor: tokio::task::JoinHandle<()>,
}

impl Drop for Site {
    fn drop(&mut self) {
        self.vendor.abort();
    }
}

impl Site {
    async fn new(pool: sqlx::PgPool) -> Self {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let seed = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&seed.admin_token).await.unwrap();
        let person = store.add_employee(&admin, "Requester").await.unwrap().id;
        let token = store.employee_session(&admin, person).await.unwrap();
        let seat = seed.seats[0];
        let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
        store
            .set_requester(&admin, seat, person, true)
            .await
            .unwrap();
        let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        file.write_all(Keyring::generate().as_ref()).unwrap();
        let key = Arc::new(Keyring::load(&path).unwrap());
        std::fs::remove_file(path).unwrap();
        let remote = Arc::new(Mutex::new(Remote::default()));
        let (base, vendor) = serve(Router::new().fallback(vendor).with_state(remote.clone())).await;
        let mut provider = Provider::new().unwrap();
        provider.fixture = Some(base);
        let (root, api) = serve(
            super::api::with_provider(Some(provider.clone()))
                .layer(Extension(CredentialKey(Some(key.clone()))))
                .with_state(store.clone()),
        )
        .await;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = format!("{root}/api/v1/chat-setup/mattermost");
        let post = |suffix: &str| {
            http.post(format!("{url}{suffix}"))
                .bearer_auth(&seed.admin_token)
        };
        let id = Uuid::new_v4();
        let plan = json!({"id":id,"label":"Intake","team_id":team,"bot_id":BOT,"remote_team":TEAM,
            "approved_server":"https://chat.example.org"});
        let preview: Value = post("/preview")
            .json(&plan)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(preview["review"]["plan"], plan);
        let mut body = json!({"plan":plan,"digest":preview["digest"],"bot_token":TOKEN});
        assert_eq!(
            http.post(&url)
                .bearer_auth(&token)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
        body["plan"]["approved_server"] = json!("https://other.example.org");
        assert_eq!(post("").json(&body).send().await.unwrap().status(), 409);
        assert_eq!(remote.lock().unwrap().reads, 0);
        body["plan"] = plan;
        assert_eq!(post("").json(&body).send().await.unwrap().status(), 200);
        let route = || Route {
            connection: id,
            actor: PERSON.into(),
            employee: person,
            conversation: CHANNEL.into(),
            seat,
        };
        let review = store.chat_route(&admin, route(), None).await.unwrap();
        store
            .chat_route(&admin, route(), review["digest"].as_str())
            .await
            .unwrap();
        let status = http
            .get(&url)
            .bearer_auth(&seed.admin_token)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(!status.contains(TOKEN) && status.contains(CHANNEL));
        api.abort();
        sqlx::query("UPDATE mattermost_direct_routes SET start_ms=start_ms-60000")
            .execute(&pool)
            .await
            .unwrap();
        Self {
            store,
            key,
            provider,
            remote,
            vendor,
        }
    }

    fn edit(&self, change: impl FnOnce(&mut Remote)) {
        change(&mut self.remote.lock().unwrap());
    }
    async fn run(&self) -> (Option<String>, i64, i64) {
        sqlx::query("UPDATE mattermost_direct_routes SET next_poll=now()")
            .execute(self.store.postgres())
            .await
            .unwrap();
        assert!(poll(&self.store, &self.provider, &self.key).await.unwrap());
        sqlx::query_as(
            "SELECT failure,cursor_ms,(SELECT count(*) FROM intake WHERE provider='mattermost')
            FROM mattermost_direct_routes",
        )
        .fetch_one(self.store.postgres())
        .await
        .unwrap()
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn mattermost_polls_scoped_messages_including_late_arrivals(pool: sqlx::PgPool) {
    let s = Site::new(pool).await;
    let at = chrono::Utc::now().timestamp_millis() - 5000;
    s.edit(|r| {
        r.posts = (0..10).map(|n| post(n, at)).collect();
        r.posts[1]["edit_at"] = json!(at + 1);
        r.posts[2]["type"] = json!("system_add_to_channel");
        r.posts[3]["root_id"] = json!(BOT);
        r.posts[4]["user_id"] = json!(BOT);
        r.posts[5]["file_ids"] = json!(["file"]);
        r.posts[6]["props"] = json!({"from_webhook":"true"});
        r.posts[7]["delete_at"] = json!(at + 10);
        r.posts[8]["create_at"] = json!(at - 100_000);
    });
    let (error, cursor, count) = s.run().await;
    assert_eq!((error, count), (None, 2));
    assert!(cursor > at);
    s.edit(|r| {
        r.posts.reverse();
        r.posts.push(post(10, at - 1000));
    });
    assert_eq!(s.run().await.2, 3);
    s.edit(|r| {
        assert_eq!(r.opens, 3);
        r.problem = "throttle";
    });
    let (problem, held, _) = s.run().await;
    assert_eq!(problem.as_deref(), Some("unavailable"));
    s.edit(|r| {
        r.problem = "changed";
        r.posts.insert(0, post(11, at));
    });
    assert_eq!(s.run().await, (Some("unavailable".into()), held, 3));
    s.edit(|r| {
        r.problem = "lost-audience";
        r.opens = 0;
    });
    assert_eq!(s.run().await, (Some("authority".into()), held, 3));
    s.edit(|r| {
        assert_eq!(r.opens, 1);
        assert!(!r.unexpected);
    });
    assert!(!poll(&s.store, &s.provider, &s.key).await.unwrap());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn mattermost_blocks_identity_and_membership_changes_before_dispatch(pool: sqlx::PgPool) {
    let s = Site::new(pool).await;
    s.edit(|r| {
        r.posts
            .push(post(0, chrono::Utc::now().timestamp_millis() - 2000))
    });
    let lease = s.store.claim_mattermost(&s.key).await.unwrap().unwrap();
    for issue in [
        "bad-bot",
        "machine",
        "disabled",
        "departed",
        "group",
        "federated",
        "third",
        "wrong-actor",
    ] {
        s.edit(|r| r.problem = issue);
        assert_eq!(
            receive(&s.store, &s.provider, &lease).await,
            Err(Failure::Authority),
            "{issue}"
        );
    }
    s.edit(|r| {
        r.problem = "gap";
        assert_eq!(r.opens, 1);
    });
    assert_eq!(
        receive(&s.store, &s.provider, &lease).await,
        Err(Failure::Backlog)
    );
    s.edit(|r| r.problem = "incomplete");
    assert_eq!(
        receive(&s.store, &s.provider, &lease).await,
        Err(Failure::Conflict)
    );
    s.edit(|r| assert!(!r.unexpected));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn mattermost_drains_tied_pages_before_advancing_and_stops_at_the_scan_limit(
    pool: sqlx::PgPool,
) {
    let s = Site::new(pool).await;
    let at = chrono::Utc::now().timestamp_millis() - 1000;
    s.edit(|r| {
        r.posts = (0..102).map(|n| post(n, at)).collect();
        for post in &mut r.posts[..84] {
            post["user_id"] = json!(BOT);
        }
    });
    // Two pages, 18 eligible requests in the same millisecond. Page one
    // cannot become the high-water mark while unverified work remains.
    assert_eq!(s.run().await, (None, 0, 16));
    let (error, checkpoint, count) = s.run().await;
    assert_eq!((error, count), (None, 18));
    assert!(checkpoint > at);
    s.edit(|r| {
        assert_eq!(r.opens, 18);
        r.posts = (0..401).map(|n| post(n, at)).collect();
    });
    assert_eq!(s.run().await, (Some("backlog".into()), checkpoint, 18));
    s.edit(|r| assert_eq!(r.opens, 18));
}
