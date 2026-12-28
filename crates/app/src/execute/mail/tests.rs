use super::*;
use axum::{
    Json, Router,
    extract::Request,
    http::header,
    response::{IntoResponse, Response},
};
use openemployee_domain::{Mode, RolePack, presets::Preset};
use openemployee_store::{Deploy, RegisterModel, Revocable};
use serde_json::{Value, json};
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use uuid::Uuid;

#[test]
fn graph_continuations_cannot_change_the_mailbox_or_query() {
    let base =
        Url::parse("https://graph.example/v1.0/me/mailFolders/inbox/messages/delta").unwrap();
    let query = "%24skiptoken=abc%2B%3D";
    assert_eq!(
        graph_link(&base, &format!("{base}?{query}"), true)
            .ok()
            .as_deref(),
        Some(query)
    );
    for link in [
        format!("{base}?$deltatoken=abc"),
        format!("{base}?{query}&$expand=attachments"),
        format!("{base}?{query}#fragment"),
        format!("https://other.invalid{}?{query}", base.path()),
        format!("https://graph.example:8080{}?{query}", base.path()),
        format!("https://user@graph.example{}?{query}", base.path()),
        format!("https://graph.example/other?{query}"),
    ] {
        assert!(graph_link(&base, &link, true).is_err());
    }
}

const GRAPH: &str = "/graph/me/mailFolders/inbox/messages/delta";
const TOKEN: &str = "synthetic-mailbox-credential";

fn graph_response(root: &str, call: usize, request: &Request) -> Response {
    assert_eq!(request.uri().path(), GRAPH);
    assert!(
        request.headers()["prefer"]
            .to_str()
            .unwrap()
            .contains("ImmutableId")
    );
    let query = request.uri().query().unwrap();
    let item = json!({"id":"opaque/1=","receivedDateTime":Utc::now(),"isDraft":false,
        "from":{"emailAddress":{"address":"finance@example.invalid"}},
        "bodyPreview":"Invoice note","subject":"Remittance"});
    match call {
        0 | 1 | 5 => {
            assert!(query.contains("receivedDateTime+ge+") && query.contains("bodyPreview"));
            if call == 0 {
                return Json(json!({"value":[item],"@odata.nextLink":"https://other.invalid/inbox?$skiptoken=a"})).into_response();
            }
            Json(json!({"value":[item,{"id":"b","isDraft":true},{"id":"c","@removed":{"reason":"deleted"}}],
                "@odata.nextLink":format!("{root}{GRAPH}?%24skiptoken=next%2B")})).into_response()
        }
        2 | 3 => {
            assert_eq!(query, "%24skiptoken=next%2B");
            if call == 2 {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(header::RETRY_AFTER, "130")],
                )
                    .into_response();
            }
            Json(json!({"value":[item],"@odata.deltaLink":format!("{root}{GRAPH}?$deltatoken=stable")})).into_response()
        }
        4 => {
            assert_eq!(query, "$deltatoken=stable");
            StatusCode::GONE.into_response()
        }
        _ => panic!("unexpected Graph request"),
    }
}

async fn gmail_response(
    store: &Store,
    token: &str,
    call: usize,
    uri: &axum::http::Uri,
) -> Response {
    let path = uri.path().strip_prefix("/gmail/users/me/").unwrap();
    let query = uri.query().unwrap();
    let data = match call {
        0 | 12 => {
            assert_eq!(path, "profile");
            json!({"historyId":"100"})
        }
        1 | 13 => {
            assert_eq!(path, "messages");
            assert!(query.contains("labelIds=INBOX") && query.contains("q=after%3A"));
            json!({"messages":[{"id":"a"},{"id":"archived"}],"nextPageToken":"page+one"})
        }
        4 => {
            assert_eq!(path, "messages");
            assert!(query.contains("pageToken=page%2Bone"));
            json!({"messages":[{"id":"gone"}]})
        }
        5 => {
            assert_eq!(path, "messages/gone");
            return StatusCode::NOT_FOUND.into_response();
        }
        6 | 9 => {
            assert_eq!(path, "history");
            assert!(query.contains("startHistoryId=100"));
            if call == 6 {
                json!({"historyId":"115","nextPageToken":"more","history":[{"messagesAdded":[{"message":{"id":"a"}},{"message":{"id":"b"}}]}]})
            } else {
                assert!(query.contains("pageToken=more"));
                json!({"historyId":"119","history":[{"labelsAdded":[{"message":{"id":"c"},"labelIds":["INBOX"]}]}]})
            }
        }
        11 => {
            assert_eq!(path, "history");
            assert!(query.contains("startHistoryId=119"));
            return StatusCode::NOT_FOUND.into_response();
        }
        2 | 3 | 7 | 8 | 10 | 14 => {
            let id = path.strip_prefix("messages/").unwrap();
            assert!(query.contains("format=metadata") && query.contains("metadataHeaders=Subject"));
            if call == 14 {
                let admin = store.authenticate(token).await.unwrap();
                let connection = sqlx::query_scalar("SELECT connection_id FROM mail_sources")
                    .fetch_one(store.postgres())
                    .await
                    .unwrap();
                store
                    .revoke(&admin, Revocable::Connection, connection)
                    .await
                    .unwrap();
            }
            json!({"id":id,"internalDate":Utc::now().timestamp_millis().to_string(),
                "labelIds":[if id=="archived" {"IMPORTANT"} else {"INBOX"}],
                "payload":{"headers":[{"name":"subject","value":"Remittance"},{"name":"From","value":"finance@example.invalid"}]},
                "snippet":"Invoice note"})
        }
        _ => panic!("unexpected Gmail request"),
    };
    Json(data).into_response()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mailbox_readers_resume_on_both_stacks_and_fence_revocation(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Fixtures", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&admin, "Settlement").await.unwrap();
    let key_path = std::env::temp_dir().join(format!("oe-mail-poller-{}", Uuid::new_v4()));
    std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&key_path)
        .unwrap()
        .write_all(Keyring::generate().as_ref())
        .unwrap();
    let key = Arc::new(Keyring::load(&key_path).unwrap());
    std::fs::remove_file(key_path).unwrap();
    let pack: RolePack =
        serde_json::from_str(include_str!("../../../../../fixtures/roles/billing.json")).unwrap();
    let digest = store.publish_role(&admin, pack.clone()).await.unwrap();
    let replay: Value =
        serde_json::from_str(include_str!("../../../../../fixtures/replay/billing.json")).unwrap();
    assert_eq!(replay["role_digest"], digest);
    let model=store.register_model(&admin,RegisterModel{profile:serde_json::from_value(
        json!({"model":"local","label":"Fixture","endpoint":"http://127.0.0.1:1","max_call_micros":0,
            "data":{"scope":"all_authorized"}})).unwrap(),credential:None},None).await.unwrap();
    let seat = store
        .deploy(
            &admin,
            Deploy {
                team_id: team.id,
                name: "Billing".into(),
                role: pack.role,
                digest: digest.clone(),
                mode: Mode::Supervised,
                primary: model.id,
                fallback: None,
                bindings: Default::default(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let counts: Arc<[AtomicUsize; 2]> = Arc::default();
    let handler = {
        let counts = counts.clone();
        let store = store.clone();
        let token = token.clone();
        let base = root.clone();
        move |req: Request| {
            let (counts, store, token, base) =
                (counts.clone(), store.clone(), token.clone(), base.clone());
            async move {
                assert_eq!(req.method(), "GET");
                assert_eq!(
                    req.headers()[header::AUTHORIZATION],
                    format!("Bearer {TOKEN}")
                );
                if req.uri().path() == GRAPH {
                    graph_response(&base, counts[0].fetch_add(1, Ordering::SeqCst), &req)
                } else {
                    gmail_response(
                        &store,
                        &token,
                        counts[1].fetch_add(1, Ordering::SeqCst),
                        req.uri(),
                    )
                    .await
                }
            }
        }
    };
    let app: Router = crate::api::router(
        store.clone(),
        Some(key.clone()),
        crate::artifacts::Artifacts(None),
    )
    .fallback(handler);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let providers = [
        (Preset::MicrosoftGraph, "graph", vec![0, 1, 1, 1, 1, 1]),
        (Preset::GoogleGmail, "gmail", vec![1, 1, 2, 3, 3, 3]),
    ];
    for (provider, path, expected) in providers {
        let created: Value = client
            .post(format!("{root}/api/v1/connections/preset"))
            .bearer_auth(&token)
            .json(
                &json!({"preset":provider,"team_id":team.id,"label":path,"credential":TOKEN,
                "endpoint":format!("{root}/{path}")}),
            )
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let connection: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
        let api = format!("{root}/api/v1/connections/{connection}/mail-intake");
        assert_eq!(
            client.get(&api).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let bind: Value = client
            .post(&api)
            .bearer_auth(&token)
            .json(&json!({"seat_id":seat,"role_digest":digest,
            "duty":"exception","lookback_hours":48}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        for (step, n) in expected.into_iter().enumerate() {
            sqlx::query("UPDATE mail_sources SET next_poll=clock_timestamp()")
                .execute(store.postgres())
                .await
                .unwrap();
            // A fresh HTTP client ensures only durable state moves between calls.
            let runtime = Runtime::new(Duration::from_secs(3)).unwrap();
            assert!(runtime.poll_mail(&store, &key).await.unwrap());
            let status: Value = client
                .get(&api)
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(status["id"], bind["id"]);
            assert!(
                !status.to_string().contains(TOKEN) && !status.to_string().contains("page+one")
            );
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM mail_items WHERE connection_id=$1
                AND evidence->>'subject'='Remittance' AND evidence->>'excerpt'='Invoice note'
                AND evidence->>'unverified_sender'='finance@example.invalid'",
            )
            .bind(connection)
            .fetch_one(store.postgres())
            .await
            .unwrap();
            assert_eq!(count, n, "{path} at step {step}: {status}");
            match (path, step) {
                ("graph", 0) => assert_eq!(status["last_failure"], "invalid_response"),
                ("graph", 2) => {
                    assert_eq!(status["last_failure"], "throttled");
                    let poll: DateTime<Utc> =
                        serde_json::from_value(status["next_poll"].clone()).unwrap();
                    assert!(poll > Utc::now() + chrono::Duration::seconds(120));
                }
                (_, 4) => assert_eq!(status["resyncs"], 1),
                ("gmail", 5) => assert_eq!(status["last_failure"], "unauthorized"),
                _ => assert!(status["last_failure"].is_null(), "{status}"),
            }
        }
        client
            .delete(format!("{api}/{}", bind["id"].as_str().unwrap()))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    assert_eq!(counts[0].load(Ordering::SeqCst), 6);
    assert_eq!(counts[1].load(Ordering::SeqCst), 15);
    server.abort();
}
