#![cfg(unix)]
//! Two compiled API processes share one disposable company. Populate encrypted
//! fixture replies directly; neither replica ever sends a model request.
use openemployee_store::{
    CallOrigin, Error, Human, Keyring, RegisterModel, Store,
    assistant::{Ask, Exchange, Reply},
};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use std::{io::Write, os::unix::fs::OpenOptionsExt, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    time::timeout,
};
use uuid::Uuid;

async fn api_command(pool: &PgPool, key: &Path) -> Command {
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(
        pool.connect_options().get_database(),
        Some(database.as_str())
    );
    url.set_path(&database);
    let mut command = Command::new(env!("CARGO_BIN_EXE_openemployee"));
    command
        .env_clear()
        .env("DATABASE_URL", url.as_str())
        .env("OPENEMPLOYEE_CREDENTIAL_KEY_FILE", key)
        .env("TOKIO_WORKER_THREADS", "2")
        .args(["serve", "--listen", "127.0.0.1:0"])
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    command
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn a_missing_credential_key_cannot_announce_a_ready_api(pool: PgPool) {
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let output = timeout(
        Duration::from_secs(20),
        api_command(&pool, &path).await.output(),
    )
    .await
    .expect("missing key must stop startup")
    .unwrap();
    assert!(!output.status.success());
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("OpenEmployee API listening on"),
        "failed initialization announced a ready listener"
    );
}

async fn serve(pool: &PgPool, key: &Path) -> (Child, String) {
    let mut child = api_command(pool, key).await.spawn().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = timeout(Duration::from_secs(20), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let host = ready
        .strip_prefix("OpenEmployee API listening on ")
        .unwrap();
    assert!(host.starts_with("127.0.0.1:"));
    (child, format!("http://{host}/api/v1/assistant"))
}

async fn fixture_reply(store: &Store, owner: &Human, id: Uuid, revision: i64, key: &Keyring) {
    let ask = Ask {
        message: format!("Private notes {revision}"),
        request_id: Uuid::new_v4(),
        expected_revision: revision,
    };
    let turn = store
        .begin_assistant_turn(owner, id, ask, key)
        .await
        .unwrap();
    assert_eq!(turn.history.len(), revision as usize);
    let CallOrigin::Processing(reservation) = turn.permit.origin else {
        panic!("not a private reservation")
    };
    let exchange = Exchange {
        message: turn.message,
        reply: Reply::Draft {
            text: "Private preface. Visit Wednesday.".into(),
        },
    };
    let ciphertext = key
        .seal_extension(
            "assistant.turn",
            reservation,
            &serde_json::to_string(&exchange).unwrap(),
        )
        .unwrap();
    sqlx::query(
        "WITH saved AS (
            UPDATE assistant_turns SET ciphertext=$1 WHERE reservation_id=$2 RETURNING thread_id)
         UPDATE assistant_threads SET revision=revision+1 FROM saved WHERE id=thread_id RETURNING id",
    )
    .bind(ciphertext)
    .bind(reservation)
    .fetch_one(store.postgres())
    .await
    .unwrap();
}

async fn waiter(db: &mut PgConnection, blocker: i32) -> i32 {
    timeout(Duration::from_secs(15), async {
        loop {
            if let Some(pid) = sqlx::query_scalar(
                "SELECT pid FROM pg_locks WHERE NOT granted
                AND $1=ANY(pg_blocking_pids(pid)) LIMIT 1",
            )
            .bind(blocker)
            .fetch_optional(&mut *db)
            .await
            .unwrap()
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("expected a blocked transaction")
}

async fn response(request: reqwest::RequestBuilder, expected: StatusCode) -> reqwest::Response {
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), expected);
    assert_eq!(response.headers()["cache-control"], "private, no-store");
    response
}

async fn ok(request: reqwest::RequestBuilder) -> Value {
    response(request, StatusCode::OK)
        .await
        .json()
        .await
        .unwrap()
}

async fn reviewed_task(http: &Client, endpoints: [&str; 2], token: &str, seat: Uuid) -> Uuid {
    let request = json!({
        "request_id": Uuid::new_v4(), "seat": seat, "destination": "human_review",
        "expected_revision": 2, "title": "Review the visit", "share": true,
        "draft": {"excerpt": "Visit Wednesday.", "correction": "Visit Thursday."}
    });
    let submit = |base: &str| {
        http.post(format!("{base}/handoffs"))
            .bearer_auth(token)
            .json(&request)
    };
    let (first, retry) = tokio::join!(ok(submit(endpoints[0])), ok(submit(endpoints[1])));
    assert_eq!(first, retry);
    assert_eq!(first["state"], "waiting");
    for base in endpoints {
        let list = ok(http.get(format!("{base}/handoffs")).bearer_auth(token)).await;
        assert_eq!(list, json!([first]));
    }
    serde_json::from_value(first["id"].clone()).unwrap()
}

enum Change {
    Forget,
    Expire,
    Revoke,
}

async fn interrupt_assignment(
    pool: &PgPool,
    http: &Client,
    token: &str,
    endpoints: [&str; 2],
    id: Uuid,
    seat: Uuid,
    change: Change,
) {
    let [a, b] = endpoints;
    let thread = format!("{b}/{id}");
    let request = json!({
        "request_id": Uuid::new_v4(), "seat": seat, "destination": "worker",
        "expected_revision": 2, "title": "Confirm the visit", "share": true,
        "outcome": "Give reception an arrival time."
    });
    let mut gate = pool.begin().await.unwrap();
    let blocker = sqlx::query_scalar("SELECT pg_backend_pid() FROM seats WHERE id=$1 FOR UPDATE")
        .bind(seat)
        .fetch_one(&mut *gate)
        .await
        .unwrap();
    let send = |base: &str| {
        http.post(format!("{base}/{id}/handoffs"))
            .bearer_auth(token)
            .json(&request)
    };
    let handoff = tokio::spawn(send(a).send());
    let held = waiter(&mut gate, blocker).await;
    let remove = || {
        response(
            http.delete(&thread).bearer_auth(token),
            StatusCode::NO_CONTENT,
        )
    };
    match change {
        Change::Forget => {
            tokio::select! {
                _ = remove() => (),
                _ = waiter(&mut gate, held) => panic!("forget waited on the blocked assignment"),
            }
        }
        Change::Expire => {
            let expire = sqlx::query(
                "UPDATE assistant_threads SET expires_at=clock_timestamp() WHERE id=$1",
            )
            .bind(id)
            .execute(pool);
            tokio::select! {
                updated = expire => assert_eq!(updated.unwrap().rows_affected(), 1),
                _ = waiter(&mut gate, held) => panic!("expiry waited on the blocked assignment"),
            }
            let list = ok(http.get(b).bearer_auth(token)).await;
            assert_eq!(list["items"], json!([]));
        }
        Change::Revoke => {
            let revoked = sqlx::query(
                "DELETE FROM request_allowlist WHERE seat_id=$1 AND principal_id=(
                     SELECT owner_id FROM assistant_threads WHERE id=$2)",
            )
            .bind(seat)
            .bind(id)
            .execute(&mut *gate)
            .await
            .unwrap();
            assert_eq!(revoked.rows_affected(), 1);
        }
    }
    gate.commit().await.unwrap();
    let denied = if matches!(change, Change::Revoke) {
        StatusCode::FORBIDDEN
    } else {
        StatusCode::NOT_FOUND
    };
    assert_eq!(handoff.await.unwrap().unwrap().status(), denied);
    response(send(b), denied).await;
    if matches!(change, Change::Revoke) {
        assert_eq!(
            ok(http.get(&thread).bearer_auth(token)).await["revision"],
            2
        );
        remove().await;
    }
    for base in endpoints {
        for path in ["", "/handoffs"] {
            response(
                http.get(format!("{base}/{id}{path}")).bearer_auth(token),
                StatusCode::NOT_FOUND,
            )
            .await;
        }
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn private_cleanup_and_revocation_overtake_a_stalled_assignment_across_replicas(
    pool: PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let person = store
        .add_employee(&admin, "Request owner")
        .await
        .unwrap()
        .id;
    let token = store.employee_session(&admin, person).await.unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(person)
        .execute(&pool)
        .await
        .unwrap();
    let actor = store.authenticate(&token).await.unwrap();
    let seat = fixture.seats[0];
    store
        .set_requester(&admin, seat, person, true)
        .await
        .unwrap();
    store.company_budget(&admin, 100).await.unwrap();
    let model = RegisterModel {
        profile: serde_json::from_value(json!({
            "label": "Unused", "model": "fixture", "data": {"scope": "all_authorized"},
            "endpoint": "http://127.0.0.1:1/unused", "max_call_micros": 5
        }))
        .unwrap(),
        credential: None,
    };
    let profile = store.register_model(&admin, model, None).await.unwrap().id;
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&path).unwrap();
    let (mut first, a) = serve(&pool, &path).await;
    let (mut second, b) = serve(&pool, &path).await;
    std::fs::remove_file(path).unwrap();
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap();
    for (index, change) in [Change::Forget, Change::Expire, Change::Revoke]
        .into_iter()
        .enumerate()
    {
        let id = Uuid::new_v4();
        let start = ok(http
            .post(&a)
            .bearer_auth(&token)
            .json(&json!({"id":id,"profile":profile,"consent":true})))
        .await;
        assert_eq!(start["id"], json!(id));
        fixture_reply(&store, &actor, id, 0, &key).await;
        fixture_reply(&store, &actor, id, 1, &key).await;
        let view = ok(http.get(format!("{b}/{id}")).bearer_auth(&token)).await;
        assert_eq!(view["revision"], 2);
        assert_eq!(view["turns"][0]["message"], "Private notes 0");
        assert_eq!(
            view["turns"][1]["reply"]["text"],
            "Private preface. Visit Wednesday."
        );
        let shared = reviewed_task(
            &http,
            [&format!("{a}/{id}"), &format!("{b}/{id}")],
            &token,
            seat,
        )
        .await;
        interrupt_assignment(&pool, &http, &token, [&a, &b], id, seat, change).await;

        let late = Ask {
            message: "Continue the draft.".into(),
            expected_revision: 2,
            request_id: Uuid::new_v4(),
        };
        assert!(matches!(
            store.begin_assistant_turn(&actor, id, late, &key).await,
            Err(Error::NotFound)
        ));
        let private: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM assistant_threads WHERE id=$1),
                    (SELECT count(*) FROM assistant_turns WHERE thread_id=$1),
                    (SELECT count(*) FROM assistant_handoffs WHERE thread_id=$1)",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(private, (0, 0, 0));
        let retained: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM tasks WHERE requester_id=$1),
                    (SELECT count(*) FROM task_delegations),
                    (SELECT count(*) FROM processing_reservations WHERE operator_id=$1 AND purpose='assistant'),
                    (SELECT count(*) FROM model_calls)",
        ).bind(person).fetch_one(&pool).await.unwrap();
        let count = index as i64 + 1;
        assert_eq!(retained, (count, 0, count * 2, 0));
        let input: Value = sqlx::query_scalar(
            "SELECT input FROM tasks WHERE id=$1 AND requester_id=$2 AND seat_id=$3 AND state='waiting'",
        ).bind(shared).bind(person).bind(seat).fetch_one(&pool).await.unwrap();
        assert_eq!(
            input,
            json!({"request":"Review the visit\nReviewed draft text: Visit Thursday.","human_review":true})
        );
    }
    first.kill().await.unwrap();
    second.kill().await.unwrap();
}
