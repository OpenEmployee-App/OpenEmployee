use axum::{
    Json, Router,
    body::Bytes,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use openemployee_domain::presets::Preset;
use openemployee_store::{Keyring, NewConnection, Store};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

pub(crate) fn fixture_key() -> Keyring {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let path = std::env::temp_dir().join(format!("oe-chat-{}", Uuid::new_v4()));
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .mode(0o600)
        .write(true)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    key
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    Denied,
    Throttled,
    ConflictingDelays,
    Duplicate,
    Mixed,
    Partial,
    WrongTarget,
    Missing,
    Normal,
}

#[derive(Clone)]
struct Mock {
    tenant: Uuid,
    employee: Uuid,
    sender: Uuid,
    activity: Arc<Mutex<Activity>>,
}

struct Activity {
    audience: Fault,
    receipt: Fault,
    checks: usize,
    posts: usize,
    unexpected: usize,
}

fn reply(fault: Fault, mut data: Value, status: StatusCode, id: &str) -> Response {
    match fault {
        Fault::Denied => return StatusCode::FORBIDDEN.into_response(),
        Fault::Throttled | Fault::ConflictingDelays => {
            let mut out = (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "137")],
            )
                .into_response();
            if fault == Fault::ConflictingDelays {
                out.headers_mut()
                    .append(header::RETRY_AFTER, "600".parse().unwrap());
            }
            return out;
        }
        Fault::Duplicate => {
            let body = data.to_string();
            return (status, format!(r#"{{"{id}":"other",{}"#, &body[1..])).into_response();
        }
        Fault::Mixed => data["error"] = json!({"code":"unavailable"}),
        Fault::Partial => return (StatusCode::PARTIAL_CONTENT, Json(data)).into_response(),
        Fault::WrongTarget => data[id] = json!("other"),
        Fault::Missing => return status.into_response(),
        Fault::Normal => {}
    }
    (status, Json(data)).into_response()
}

async fn handle(State(mock): State<Mock>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let bytes: Bytes = axum::body::to_bytes(body, 8192).await.unwrap();
    let mut state = mock.activity.lock().unwrap();
    let member = |id| {
        json!({
            "@odata.type":"#microsoft.graph.aadUserConversationMember","userId":id,"tenantId":mock.tenant
        })
    };
    match (parts.method, parts.uri.path()) {
        (Method::GET, "/me") => Json(json!({"id":mock.sender})).into_response(),
        (Method::GET, "/chats/direct") => {
            state.checks += 1;
            reply(
                state.audience,
                json!({"id":"direct","chatType":"oneOnOne",
                "members":[member(mock.employee),member(mock.sender)]}),
                StatusCode::OK,
                "id",
            )
        }
        (Method::GET, "/conversations.info") => {
            assert_eq!(parts.uri.query(), Some("channel=D1"));
            state.checks += 1;
            reply(
                state.audience,
                json!({"ok":true,
                "channel":{"is_im":true, "id":"D1","user":"U1"}}),
                StatusCode::OK,
                "channel",
            )
        }
        (Method::POST, "/chat.postMessage") => {
            state.posts += 1;
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["channel"], "D1");
            assert_eq!(body["thread_ts"], "17312.001");
            assert_eq!(body["text"], "Reviewed result");
            reply(
                state.receipt,
                json!({"ok":true,"channel":"D1","ts":"17312.002"}),
                StatusCode::OK,
                "channel",
            )
        }
        (Method::POST, "/chats/direct/messages") => {
            state.posts += 1;
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                body,
                json!({"body":{"contentType":"text","content":"Reviewed result"}})
            );
            reply(
                state.receipt,
                json!({"chatId":"direct","id":"12345"}),
                StatusCode::CREATED,
                "chatId",
            )
        }
        _ => {
            state.unexpected += 1;
            StatusCode::NOT_FOUND.into_response()
        }
    }
}

// Inject only the approved inbound route and completed draft. The separate
// review, reservation, HTTP conversation checks, journal and receipt are real.
async fn exercise(pool: sqlx::PgPool, teams: bool) {
    use Fault::*;
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seed = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seed.admin_token).await.unwrap();
    let person = store
        .add_employee(&admin, "Notification recipient")
        .await
        .unwrap();
    let seat = seed.seats[0];
    store
        .set_requester(&admin, seat, person.id, true)
        .await
        .unwrap();
    let key = fixture_key();
    let mock = Mock {
        tenant: Uuid::new_v4(),
        employee: Uuid::new_v4(),
        sender: Uuid::new_v4(),
        activity: Arc::new(Mutex::new(Activity {
            audience: Normal,
            receipt: Normal,
            checks: 0,
            posts: 0,
            unexpected: 0,
        })),
    };
    let app = Router::new().fallback(handle).with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (provider, preset) = if teams {
        ("teams", Preset::Teams)
    } else {
        ("slack", Preset::Slack)
    };
    let id = store
        .register_connection(
            &admin,
            NewConnection {
                provider: provider.into(),
                label: "Chat notice fixture".into(),
                team_id: None,
                endpoint,
                credential: Some("fixture-notice".into()),
                operations: preset.operations(),
            },
            Some(&key),
        )
        .await
        .unwrap()
        .id;

    let actor = if teams {
        sqlx::query("INSERT INTO teams_ingress VALUES($1,$2,gen_random_uuid(),'http://localhost','http://localhost/keys')")
            .bind(id).bind(mock.tenant).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO teams_actor_links VALUES($1,$2,$3)")
            .bind(id)
            .bind(mock.employee)
            .bind(person.id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO teams_result_routes VALUES($1,$2,$3,'direct')")
            .bind(id)
            .bind(mock.employee)
            .bind(mock.sender)
            .execute(&pool)
            .await
            .unwrap();
        mock.employee.to_string()
    } else {
        sqlx::query(
            "INSERT INTO slack_ingress(connection_id,workspace,signing_secret,deliver_results)
                     VALUES($1,'T1','fixture'::bytea,true)",
        )
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO slack_actor_links VALUES($1,'U1',$2)")
            .bind(id)
            .bind(person.id)
            .execute(&pool)
            .await
            .unwrap();
        "U1".to_owned()
    };
    let step = || async {
        let timeout = Duration::from_secs(2);
        if teams {
            crate::teams_delivery::Delivery::new(timeout)
                .unwrap()
                .step(&store, Some(&key))
                .await
                .unwrap()
        } else {
            crate::slack::Delivery::new(timeout)
                .unwrap()
                .step(&store, Some(&key))
                .await
                .unwrap()
        }
    };
    for (audience, receipt, expected) in [
        (Throttled, Normal, "verified"),
        (Denied, Normal, "blocked"),
        (ConflictingDelays, Normal, "blocked"),
        (WrongTarget, Normal, "blocked"),
        (Mixed, Normal, "blocked"),
        (Partial, Normal, "blocked"),
        (Duplicate, Normal, "blocked"),
        (Normal, WrongTarget, "uncertain"),
        (Normal, Throttled, "uncertain"),
        (Normal, Missing, "uncertain"),
        (Normal, Mixed, "uncertain"),
        (Normal, Duplicate, "uncertain"),
        (Normal, Partial, "uncertain"),
    ] {
        let task = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
                     VALUES($1,$2,$3,'Pending handoff','{}','waiting')",
        )
        .bind(task)
        .bind(seat)
        .bind(person.id)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO task_reply_routes(task_id,provider,connection_id,channel,thread_id,external_actor)
                     VALUES($1,$2,$3,'D1','17312.001',$4)")
            .bind(task).bind(provider).bind(id).bind(&actor).execute(&pool).await.unwrap();
        sqlx::query(include_str!("../../../store/src/tests/verified-report.sql"))
            .bind(task)
            .bind("Private notes")
            .execute(&pool)
            .await
            .unwrap();
        store
            .verify_outcome(&admin, task, 1, Some("Reviewed result"))
            .await
            .unwrap();
        let counts = || {
            let state = mock.activity.lock().unwrap();
            assert_eq!(state.unexpected, 0, "{audience:?} {receipt:?}");
            (state.checks, state.posts)
        };
        let (checks, posts) = counts();
        {
            let mut state = mock.activity.lock().unwrap();
            state.audience = audience;
            state.receipt = receipt;
        }
        if audience == Throttled {
            assert!(!step().await);
            assert!(!step().await);
            assert_eq!(counts(), (checks + 1, posts));
            // Advance the fixture deadline only after proving that a replacement
            // worker respected the durable Retry-After window.
            let sql = if teams {
                "UPDATE teams_deliveries SET ready_at=clock_timestamp()
                 WHERE task_id=$1 AND state='queued' AND token IS NULL
                   AND ready_at > clock_timestamp() + interval '120 seconds'"
            } else {
                "UPDATE slack_deliveries SET ready_at=clock_timestamp()
                 WHERE task_id=$1 AND state='queued' AND token IS NULL
                   AND ready_at > clock_timestamp() + interval '120 seconds'"
            };
            assert_eq!(
                sqlx::query(sql)
                    .bind(task)
                    .execute(&pool)
                    .await
                    .unwrap()
                    .rows_affected(),
                1
            );
            mock.activity.lock().unwrap().audience = Normal;
        }
        let posted = expected != "blocked";
        assert_eq!(step().await, posted, "{audience:?} {receipt:?}");
        assert!(!step().await);
        assert_eq!(
            counts(),
            (
                checks + 1 + usize::from(audience == Throttled),
                posts + usize::from(posted)
            )
        );
        let (state, proof): (String, Option<String>) = sqlx::query_as(
            "SELECT state, message_ts FROM slack_deliveries WHERE task_id=$1 AND token IS NULL
             UNION ALL SELECT state, message_id FROM teams_deliveries WHERE task_id=$1 AND token IS NULL",
        ).bind(task).fetch_one(&pool).await.unwrap();
        assert_eq!(state, expected, "{audience:?} {receipt:?}");
        assert_eq!(
            proof.as_deref(),
            (expected == "verified").then_some(if teams { "12345" } else { "17312.002" })
        );
    }
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn slack_direct_thread_preflight_and_post_receipts(pool: sqlx::PgPool) {
    exercise(pool, false).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn teams_private_chat_preflight_and_post_receipts(pool: sqlx::PgPool) {
    exercise(pool, true).await;
}
