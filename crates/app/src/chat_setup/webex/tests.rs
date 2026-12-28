use super::*;
use axum::{
    http::{Method, Uri, header},
    response::IntoResponse,
};
use openemployee_store::chat_routing::Route;
use ring::hmac;
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

const TOKEN: &str = "fixture-bot-credential";

async fn serve(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    (
        base,
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
    )
}

#[derive(Default)]
struct Vendor {
    posts: AtomicUsize,
    saved: Mutex<Option<Value>>,
}

async fn vendor(
    State(remote): State<Arc<Vendor>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    assert_eq!(headers[header::AUTHORIZATION], format!("Bearer {TOKEN}"));
    let mut saved = remote.saved.lock().unwrap();
    let reply = match (method, uri.path()) {
        (Method::GET, "/v1/people/me") => json!({"id":"bot","type":"bot","orgId":"bot-owner"}),
        (Method::GET, "/v1/webhooks") => json!({"items":saved.iter().collect::<Vec<_>>()}),
        (Method::POST, "/v1/webhooks") => {
            remote.posts.fetch_add(1, Ordering::SeqCst);
            let mut hook: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(hook["filter"], "roomType=direct");
            hook["id"] = json!("hook");
            hook["status"] = json!("active");
            hook["ownedBy"] = json!("creator");
            *saved = Some(hook);
            // Provider committed the registration but its receipt was lost.
            return StatusCode::BAD_GATEWAY.into_response();
        }
        (Method::GET, "/v1/webhooks/hook") => saved.clone().unwrap(),
        (Method::GET, "/v1/people/member") => {
            json!({"id":"member","type":"person","orgId":"employees"})
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(reply).into_response()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn lost_receipt_recovery_and_signed_redelivery_create_one_authorized_task(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seed = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seed.admin_token).await.unwrap();
    let person = store.add_employee(&admin, "Requester").await.unwrap().id;
    let employee = store.employee_session(&admin, person).await.unwrap();
    let seat = seed.seats[0];
    store
        .set_requester(&admin, seat, person, true)
        .await
        .unwrap();
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut f = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    f.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Arc::new(Keyring::load(&path).unwrap());
    std::fs::remove_file(&path).unwrap();

    let remote = Arc::new(Vendor::default());
    let now = chrono::Utc::now();
    let provider = Router::new()
        .route(
            "/v1/messages/msg",
            get(move || async move {
                Json(
                    json!({"id":"msg","personId":"member","roomId":"room","roomType":"direct",
          "created":now,"text":"Review onboarding."}),
                )
            }),
        )
        .fallback(vendor)
        .with_state(remote.clone());
    let (base, vendor_server) = serve(provider).await;
    let service = routes(Service {
        fixture: Some(base),
    })
    .layer(Extension(CredentialKey(Some(key))))
    .with_state(store.clone());
    let (base, server) = serve(service).await;
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let root = format!("{base}/api/v1/chat-setup/webex");
    let post = |suffix: &str| {
        http.post(format!("{root}{suffix}"))
            .bearer_auth(&seed.admin_token)
    };
    let token = json!({"bot_token":TOKEN});
    for suffix in ["", "/identity"] {
        let error = post(suffix)
            .json(&json!({TOKEN:"wrong field"}))
            .send()
            .await
            .unwrap();
        assert_eq!(error.status(), 400);
        assert!(!error.text().await.unwrap().contains(TOKEN));
    }
    assert_eq!(
        http.post(format!("{root}/identity"))
            .bearer_auth(&employee)
            .json(&token)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let bot: Value = post("/identity")
        .json(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(bot, json!({"bot_id":"bot"}));
    let id = Uuid::new_v4();
    let plan = json!({"id":id,"org_id":"employees","bot_id":"bot","origin":"https://work.example.org",
                    "label":"Reception","team_id":null});
    let review: Value = post("/preview")
        .json(&plan)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(review["review"]["plan"], plan);
    let create = json!({"plan":plan,"digest":review["digest"],"bot_token":TOKEN});
    for _ in 0..2 {
        let failed = post("").json(&create).send().await.unwrap();
        assert_eq!(failed.status(), 409);
        assert!(!failed.text().await.unwrap().contains(TOKEN));
    }
    let list = http
        .get(&root)
        .bearer_auth(&seed.admin_token)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(list.contains("uncertain") && !list.contains(TOKEN));
    let saved = remote.saved.lock().unwrap().clone().unwrap();
    let secret = saved["secret"].as_str().unwrap();
    assert!(!list.contains(secret));
    assert_eq!(
        post(&format!("/{id}/reconcile"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(remote.posts.load(Ordering::SeqCst), 1);
    let route = || Route {
        connection: id,
        actor: "member".into(),
        employee: person,
        conversation: "room".into(),
        seat,
    };
    let preview = store.chat_route(&admin, route(), None).await.unwrap();
    store
        .chat_route(&admin, route(), preview["digest"].as_str())
        .await
        .unwrap();
    let event = serde_json::to_vec(&json!({"id":"hook","resource":"messages","event":"created",
        "actorId":"member","createdBy":"bot","data":{"id":"msg","roomId":"room","personId":"member",
            "created":now,"text":"Untrusted notification text"}}))
    .unwrap();
    let inbound = || {
        http.post(format!("{base}/api/v1/ingress/webex/{id}"))
            .body(event.clone())
    };
    assert_eq!(inbound().send().await.unwrap().status(), 401);
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let mac = hex::encode(hmac::sign(&key, &event).as_ref());
    for _ in 0..2 {
        let response = inbound()
            .header("x-webex-signature", format!("SHA-256={mac}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 204);
    }
    let rows: Vec<(Uuid, Uuid, Value)> = sqlx::query_as(
        "SELECT seat_id,requester_id,input FROM tasks JOIN intake ON tasks.id=intake.task_id
         WHERE intake.connection=$1 AND intake.provider='webex' AND event_id='msg'",
    )
    .bind(id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![(
            seat,
            person,
            json!({"source":"webex","request":"Review onboarding."})
        )]
    );
    vendor_server.abort();
    server.abort();
}
