use super::*;
use crate::{api::CredentialKey, chat_setup::api::routes_with_client};
use axum::{
    Form, Json, Router,
    http::{HeaderMap, header},
    routing::post,
};
use std::{
    collections::HashMap,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use url::Url;
use uuid::Uuid;

const CONFIG: &str = "fixture-configuration";

fn keyring() -> Keyring {
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    key
}

async fn serve(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, server)
}

fn plan(name: &str) -> Plan {
    Plan {
        id: Uuid::new_v4(),
        name: name.into(),
        workspace: "TTEAM".into(),
        origin: "https://desk.example.org".into(),
        team_id: None,
        organization_token: true,
        deliver_results: true,
    }
}

#[tokio::test]
async fn recovery_export_is_read_only_and_matches_the_exact_app() {
    use crate::chat_setup::reconcile::compare;
    let p = plan("Support");
    let mut manifest = p.manifest().unwrap();
    manifest["_metadata"] = json!({"major_version":1,"minor_version":1});
    manifest["settings"]["is_hosted"] = json!(false);
    manifest["oauth_config"]["scopes"]["user"] = json!([]);
    manifest["oauth_config"]["scopes"]["bot"]
        .as_array_mut()
        .unwrap()
        .reverse();
    let vendor = Router::new().route(
        "/apps.manifest.export",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let mut m = manifest.clone();
            async move {
                assert_eq!(headers["authorization"], format!("Bearer {CONFIG}"));
                assert_eq!(body.as_object().unwrap().len(), 1);
                match body["app_id"].as_str().unwrap() {
                    "AMATCH" => {}
                    "ASCOPES" => m["oauth_config"]["scopes"]["user"] = json!(["users:read"]),
                    "AURL" => {
                        m["settings"]["event_subscriptions"]["request_url"] =
                            json!("https://different.example.org")
                    }
                    "AEXTRA" => m["features"]["shortcuts"] = json!([{"name":"extra"}]),
                    _ => return Json(json!({"ok":false,"error":"vendor detail"})),
                }
                Json(json!({"ok":true,"manifest":m}))
            }
        }),
    );
    let (base, server) = serve(vendor).await;
    let mut slack = Slack::new().unwrap();
    slack.base = base;
    let review = compare(&slack, &p, "AMATCH", "12.34", CONFIG)
        .await
        .unwrap();
    assert_eq!(review["review"]["manifest"], p.manifest().unwrap());
    assert!(!review.to_string().contains(CONFIG));
    let changed = compare(&slack, &p, "AMATCH", "12.56", CONFIG)
        .await
        .unwrap();
    assert_ne!(review["digest"], changed["digest"]);
    for id in ["ASCOPES", "AURL", "AEXTRA", "ADELETED"] {
        let err = compare(&slack, &p, id, "12.34", CONFIG).await.unwrap_err();
        assert!(!err.to_string().contains("vendor detail"));
    }
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn interrupted_setup_remains_readable_after_leaving_the_recent_list(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Chat", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let employee = store.add_employee(&admin, "Operator").await.unwrap();
    let other = store.employee_session(&admin, employee.id).await.unwrap();
    let original = plan("Operations");
    let preview = original.preview().unwrap();
    let digest = preview["digest"].as_str().unwrap();
    store
        .reserve_slack_setup(&admin, &original, digest)
        .await
        .unwrap();
    store
        .slack_setup_incomplete(original.id, digest, false)
        .await
        .unwrap();
    let later: Vec<_> = (0..100)
        .map(|n| plan(&format!("Another {n}")).preview().unwrap())
        .collect();
    sqlx::query("INSERT INTO slack_app_setups(id,workspace,label,spec,digest,requested_by,state)
        SELECT (p->'plan'->>'id')::uuid,p->'plan'->>'workspace',p->'plan'->>'name',p->'plan',p->>'digest',$1,'rejected'
        FROM jsonb_array_elements($2::jsonb) p")
        .bind(admin.id()).bind(json!(later)).execute(&pool).await.unwrap();
    // No API client or installation key is needed to read this receipt.
    let app = routes_with_client(None)
        .layer(axum::Extension(CredentialKey(None)))
        .with_state(store);
    let (address, server) = serve(app).await;
    let root = format!("{address}/api/v1/chat-setup/slack");
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let listing = http
        .get(&root)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(listing["items"].as_array().unwrap().len(), 100);
    assert!(!listing.to_string().contains(&original.id.to_string()));
    let read = |id, actor: &str| http.get(format!("{root}/{id}")).bearer_auth(actor).send();
    assert_eq!(read(original.id, &other).await.unwrap().status(), 403);
    assert_eq!(read(Uuid::new_v4(), &token).await.unwrap().status(), 404);
    let receipt = read(original.id, &token).await.unwrap();
    assert_eq!(receipt.status(), 200);
    assert_eq!(
        receipt.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert!(!receipt.headers().contains_key(header::SET_COOKIE));
    let record = receipt.json::<Value>().await.unwrap();
    assert_eq!(record["spec"], preview["plan"]);
    assert_eq!(record["digest"], digest);
    assert_eq!(record["state"], "uncertain");
    assert_eq!(record.as_object().unwrap().len(), 5);
    let untouched: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM slack_install_challenges)
        AND NOT EXISTS(SELECT FROM connections) AND (SELECT count(*) FROM slack_app_setups)=101",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(untouched);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn validation_failures_are_distinct_from_rejected_and_uncertain_writes(pool: sqlx::PgPool) {
    use axum::{http::StatusCode, response::IntoResponse};
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Chat", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let writes = attempts.clone();
    let vendor = Router::new()
        .route(
            "/apps.manifest.validate",
            post(|Json(body): Json<Value>| async move {
                let spec: Value = serde_json::from_str(body["manifest"].as_str().unwrap()).unwrap();
                match spec["display_information"]["name"].as_str().unwrap() {
                    "Expired" => {
                        Json(json!({"ok":false,"error":"token_expired","message":"private detail"}))
                            .into_response()
                    }
                    "Limited" => (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(header::RETRY_AFTER, "37")],
                        "private detail",
                    )
                        .into_response(),
                    "Conflicting" => {
                        let mut res = StatusCode::TOO_MANY_REQUESTS.into_response();
                        for delay in ["21", "43"] {
                            res.headers_mut()
                                .append(header::RETRY_AFTER, delay.parse().unwrap());
                        }
                        res
                    }
                    "Invalid" => (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(header::RETRY_AFTER, "private detail")],
                    )
                        .into_response(),
                    "Offline" => StatusCode::BAD_GATEWAY.into_response(),
                    "Errors" => Json(json!({"ok":true,"errors":[{"message":"private detail"}]}))
                        .into_response(),
                    _ => Json(json!({"ok":true})).into_response(),
                }
            }),
        )
        .route(
            "/apps.manifest.create",
            post(move || {
                let attempt = writes.fetch_add(1, Ordering::SeqCst);
                async move {
                    match attempt {
                        0 => (
                            StatusCode::TOO_MANY_REQUESTS,
                            [(header::RETRY_AFTER, "53")],
                            "private detail",
                        )
                            .into_response(),
                        _ => StatusCode::BAD_GATEWAY.into_response(),
                    }
                }
            }),
        );
    let (base, provider) = serve(vendor).await;
    let mut slack = Slack::new().unwrap();
    slack.base = base;
    let router = routes_with_client(Some(slack))
        .layer(axum::Extension(CredentialKey(Some(Arc::new(keyring())))))
        .with_state(store.clone());
    let (address, server) = serve(router).await;
    let root = format!("{address}/api/v1/chat-setup/slack");
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let create = |p: &Plan| {
        http.post(&root)
            .bearer_auth(&token)
            .json(&json!({
                "plan":p, "digest":p.preview().unwrap()["digest"], "configuration_token":CONFIG,
            }))
            .send()
    };
    for (name, reason) in [
        ("Expired", "token expiry"),
        ("Limited", "at least 37 seconds"),
        ("Invalid", "Wait before"),
        ("Conflicting", "Wait before"),
        ("Offline", "did not confirm"),
        ("Errors", "did not validate"),
    ] {
        let p = plan(name);
        let res = create(&p).await.unwrap();
        assert_eq!(res.status(), StatusCode::CONFLICT);
        let reply = res.json::<Value>().await.unwrap();
        assert_eq!(reply["error"]["code"], "slack_validation_failed", "{name}");
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(
            message.contains(reason) && message.contains("No create request was sent."),
            "{name}"
        );
        assert!(!message.contains("private detail") && !message.contains(CONFIG));
        assert!(
            store
                .slack_setups(&admin, Some(p.id))
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 0);
    }
    let p = plan("Operations");
    let res = create(&p).await.unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let reply = res.json::<Value>().await.unwrap();
    assert_eq!(reply["error"]["code"], "slack_creation_rejected");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("at least 53 seconds")
    );
    assert!(!reply.to_string().contains("private detail"));
    assert_eq!(
        store.slack_setups(&admin, Some(p.id)).await.unwrap()[0].state,
        "rejected"
    );
    assert_eq!(create(&p).await.unwrap().status(), StatusCode::CONFLICT);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    let replacement = plan("Operations");
    for _ in 0..2 {
        let res = create(&replacement).await.unwrap();
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(
            res.json::<Value>().await.unwrap()["error"]["code"],
            "conflict"
        );
    }
    assert_eq!(
        store
            .slack_setups(&admin, Some(replacement.id))
            .await
            .unwrap()[0]
            .state,
        "uncertain"
    );
    assert_eq!(
        create(&plan("Operations")).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    server.abort();
    provider.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn slack_registration_install_and_uncertain_create(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let key = Arc::new(keyring());
    let token = store.bootstrap("Chat", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let employee = store.add_employee(&admin, "Employee").await.unwrap();
    let employee = store.employee_session(&admin, employee.id).await.unwrap();
    let creates = Arc::new(AtomicUsize::new(0));
    let calls = creates.clone();
    let vendor=Router::new()
        .route("/apps.manifest.validate",post(|headers:HeaderMap,Json(body):Json<Value>|async move{
            assert_eq!(headers["authorization"],format!("Bearer {CONFIG}"));
            assert!(body.get("team_id").is_none());
            assert!(body["manifest"].is_string());
            Json(json!({"ok":true,"errors":[]}))
        }))
        .route("/apps.manifest.create",post(move|headers:HeaderMap,Json(body):Json<Value>|{
            calls.fetch_add(1,Ordering::SeqCst);
            async move{
                assert_eq!(headers["authorization"],format!("Bearer {CONFIG}"));
                assert_eq!(body["team_id"],"TTEAM");
                let manifest:Value=serde_json::from_str(body["manifest"].as_str().unwrap()).unwrap();
                Json(match manifest["display_information"]["name"].as_str().unwrap(){
                    "Missing"=>json!({"ok":true,"app_id":"AINCOMPLETE"}),
                    "Rejected"=>json!({"ok":false,"error":"invalid_manifest","errors":[{"message":"private vendor message"}]}),
                    _=>json!({"ok":true,"app_id":"ATEST","credentials":{"client_id":"123.456","client_secret":"fixture-client","signing_secret":"fixture-signing","verification_token":"never-return"},"oauth_authorize_url":"https://ignored.example/"})
                })
            }
        }))
        .route("/oauth.v2.access",post(|headers:HeaderMap,Form(body):Form<HashMap<String,String>>|async move{
            assert!(headers["authorization"].to_str().unwrap().starts_with("Basic "));
            assert!(body["redirect_uri"].ends_with("/callback"));
            let mut reply=json!({"ok":true,"access_token":"xoxb-fixture","app_id":"ATEST","token_type":"bot","bot_user_id":"UBOT","team":{"id":"TTEAM"},"scope":"commands,im:read,im:write,app_mentions:read,chat:write"});
            match body["code"].as_str(){
                "wrong-team"=>reply["team"]["id"]=json!("TOTHER"),
                "wrong-app"=>reply["app_id"]=json!("AOTHER"),
                "scope"=>reply["scope"]=json!("commands"),
                "ok"=>{},
                _=>unreachable!(),
            }
            Json(reply)
        }));
    let (base, slack_server) = serve(vendor).await;
    let mut client = Slack::new().unwrap();
    client.base = base;
    let router = routes_with_client(Some(client))
        .layer(axum::Extension(CredentialKey(Some(key.clone()))))
        .with_state(store.clone());
    let (address, server) = serve(router).await;
    let root = format!("{address}/api/v1/chat-setup/slack");
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let p = plan("Operations");
    let submit = |p: &Plan| json!({"plan":p,"digest":p.preview().unwrap()["digest"],"configuration_token":CONFIG});
    let create = |body: &Value| http.post(&root).bearer_auth(&token).json(body).send();
    let mut request = submit(&p);
    assert_eq!(
        http.post(&root)
            .bearer_auth(employee)
            .json(&request)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    request["plan"]["name"] = json!("Another");
    assert_eq!(create(&request).await.unwrap().status(), 409);
    assert_eq!(creates.load(Ordering::SeqCst), 0);
    for _ in 0..2 {
        let result = create(&submit(&p)).await.unwrap();
        assert_eq!(result.status(), 200);
        assert_eq!(
            result.json::<Value>().await.unwrap(),
            json!({"connection":p.id})
        );
    }
    assert_eq!(creates.load(Ordering::SeqCst), 1);
    for (label, expected) in [("Missing", "uncertain"), ("Rejected", "rejected")] {
        let failed = plan(label);
        for _ in 0..2 {
            let response = create(&submit(&failed)).await.unwrap();
            assert_eq!(response.status(), 409);
            assert!(
                !response
                    .text()
                    .await
                    .unwrap()
                    .contains("private vendor message")
            );
        }
        assert_eq!(
            store.slack_setups(&admin, Some(failed.id)).await.unwrap()[0].state,
            expected
        );
    }
    assert_eq!(creates.load(Ordering::SeqCst), 3);
    let install_url = format!("{root}/{}/install", p.id);
    let callback = format!("{root}/{}/callback", p.id);
    assert_eq!(
        http.post(&install_url)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    for code in ["declined", "wrong-team", "wrong-app", "scope", "ok"] {
        let res = http
            .post(&install_url)
            .header(header::ORIGIN, &p.origin)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let cookie = res.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .to_owned();
        assert!(cookie.contains("Secure; HttpOnly; SameSite=Lax"));
        let link = res.json::<Value>().await.unwrap();
        let auth = Url::parse(link["authorize"].as_str().unwrap()).unwrap();
        assert_eq!(auth.host_str(), Some("slack.com"));
        let params: HashMap<_, _> = auth.query_pairs().collect();
        assert_eq!(params["team"], "TTEAM");
        assert_eq!(params["redirect_uri"], p.callback());
        if code == "declined" {
            let declined = || {
                http.get(&callback)
                    .header(header::COOKIE, cookie.split(';').next().unwrap())
                    .header("sec-fetch-dest", "document")
                    .query(&[
                        ("error", "fixture-refusal"),
                        ("state", params["state"].as_ref()),
                    ])
                    .send()
            };
            let denied = declined().await.unwrap();
            assert_eq!(denied.status(), 400);
            assert!(
                denied.headers()[header::SET_COOKIE]
                    .to_str()
                    .unwrap()
                    .contains("Max-Age=0")
            );
            let page = denied.text().await.unwrap();
            assert!(
                page.contains("Slack installation not approved")
                    && !page.contains("fixture-refusal")
            );
            let stale = declined().await.unwrap();
            assert_eq!(stale.status(), 403);
            assert!(stale.headers().get(header::SET_COOKIE).is_none());
            assert!(
                stale
                    .text()
                    .await
                    .unwrap()
                    .contains("Check Slack installation")
            );
            continue;
        }
        let request = || {
            http.get(&callback)
                .header(
                    "sec-fetch-dest",
                    if code == "ok" { "document" } else { "empty" },
                )
                .header(header::COOKIE, cookie.split(';').next().unwrap())
                .query(&[("code", code), ("state", params["state"].as_ref())])
                .send()
        };
        let result = request().await.unwrap();
        assert_eq!(result.status(), if code == "ok" { 200 } else { 409 });
        if code == "ok" {
            assert!(
                result.headers()[header::SET_COOKIE]
                    .to_str()
                    .unwrap()
                    .contains("Max-Age=0")
            );
            let page = result.text().await.unwrap();
            assert!(page.contains("<title>Slack installation verified</title>"));
            assert!(!page.contains(params["state"].as_ref()));
        } else {
            assert!(result.json::<Value>().await.unwrap()["error"].is_object());
        }
        assert_eq!(request().await.unwrap().status(), 403);
    }
    let stored: (bool, bool, bool) = sqlx::query_as(
        "SELECT s.client_secret IS NULL, i.deliver_results,
        c.secret IS NOT NULL FROM slack_app_setups s JOIN connections c USING (id)
        JOIN slack_ingress i ON i.connection_id=s.id WHERE s.id=$1 AND s.state='installed'",
    )
    .bind(p.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored, (true, true, true));
    let listed = http.get(&root).bearer_auth(&token).send().await.unwrap();
    assert_eq!(listed.headers()[header::CACHE_CONTROL], "private, no-store");
    let listing = listed.text().await.unwrap();
    assert!(listing.contains("installed"));
    let status = http
        .get(format!("{root}/{}", p.id))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(status["state"], "installed");
    assert_eq!(status["app_id"], "ATEST");
    assert_eq!(status["spec"]["id"], json!(p.id));
    assert_eq!(creates.load(Ordering::SeqCst), 3);
    for secret in [
        CONFIG,
        "fixture-signing",
        "fixture-client",
        "xoxb-fixture",
        "never-return",
    ] {
        assert!(!listing.contains(secret));
        assert!(!status.to_string().contains(secret));
    }
    server.abort();
    slack_server.abort();
}
