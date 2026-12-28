//! The Community executable must enforce a retained review condition even
//! when there is no component installed to issue the required evidence.
use openemployee_store::{Step, Store};
use serde_json::{Value, json};
use std::{io::Write, os::unix::fs::OpenOptionsExt, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};
use uuid::Uuid;

fn command() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_openemployee"));
    c.env_clear()
        .env("TOKIO_WORKER_THREADS", "2")
        .kill_on_drop(true);
    c
}

struct Session(std::path::PathBuf);

impl Session {
    fn new(token: &str) -> Self {
        let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let mut handle = std::fs::File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        let file = Self(path);
        writeln!(handle, "{token}").unwrap();
        file
    }

    fn review(&self, origin: &str, task: Uuid, digest: Option<&str>) -> Command {
        let mut cmd = command();
        cmd.args([
            "review",
            &task.to_string(),
            "--origin",
            origin,
            "--token-file",
        ])
        .arg(&self.0);
        if let Some(d) = digest {
            cmd.args(["--approve", d]);
        }
        cmd
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[tokio::test]
async fn unconfirmed_decisions_are_not_forwarded_or_retried() {
    use axum::{
        Json, Router,
        http::{StatusCode, header},
        routing::{get, post},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let session = Session::new("fixture-local-session");
    let task = Uuid::new_v4();
    let proposal = Uuid::new_v4();
    let origin = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", origin.local_addr().unwrap());
    let decisions = Arc::new(AtomicUsize::new(0));
    let counter = decisions.clone();
    let response = json!({
        "status":"pending","task_id":task,"proposal_id":proposal,"digest":"a".repeat(64),
        "effect":{"capability":"fixture.record.put","arguments":{"status":"matched"},
            "target":{"connection":Uuid::new_v4(),"resource":"demo/billing/24"}}
    });
    let app = Router::new()
        .route(
            &format!("/api/v1/tasks/{task}/review"),
            get(move || async move { Json(response) }),
        )
        .route(
            &format!("/api/v1/proposals/{proposal}/approve"),
            post(move || {
                let n = counter.fetch_add(1, Ordering::SeqCst);
                async move {
                    let status = if n == 0 {
                        StatusCode::SERVICE_UNAVAILABLE
                    } else {
                        StatusCode::TEMPORARY_REDIRECT
                    };
                    (
                        status,
                        [(header::LOCATION, "/unexpected")],
                        "private downstream error",
                    )
                }
            }),
        )
        .route("/unexpected", post(|| async { StatusCode::NO_CONTENT }));
    let server = tokio::spawn(async move { axum::serve(origin, app).await.unwrap() });
    for count in 1..=2 {
        let result = session
            .review(&base, task, Some(&"a".repeat(64)))
            .output()
            .await
            .unwrap();
        assert_eq!(decisions.load(Ordering::SeqCst), count);
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains("Approval was not confirmed"));
        assert!(!error.contains("private downstream error"));
    }
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn terminal_review_requires_current_authority_and_preserves_device_conditions(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let requester = store.add_employee(&admin, "Requester").await.unwrap();
    let other = store.employee_session(&admin, requester.id).await.unwrap();
    let seat = seeded.seats[0];
    store
        .set_requester(&admin, seat, requester.id, true)
        .await
        .unwrap();
    let human = store.authenticate(&other).await.unwrap();
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    url.set_path(pool.connect_options().get_database().unwrap());
    let session = Session::new(&seeded.admin_token);
    let mut server = command()
        .env("DATABASE_URL", url.as_str())
        .args(["serve", "--listen", "127.0.0.1:0"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
    let ready = tokio::time::timeout(Duration::from_secs(20), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let host = ready
        .strip_prefix("OpenEmployee API listening on ")
        .unwrap();
    assert!(host.starts_with("127.0.0.1:"));
    let origin = format!("http://{host}");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (revision, capability) in [(1_i64, "web.search"), (2, "fixture.record.put")] {
        let rules = json!({"require_review":["web.search","fixture.record.put"],
            "review_proof":{"provider":"fleet","tenant":"north","public_key":"A".repeat(43),
            "capabilities":[capability]}});
        sqlx::query(
            "INSERT INTO company_control_versions(revision,created_by,rules) VALUES($1,$2,$3)",
        )
        .bind(revision)
        .bind(admin.id())
        .bind(rules)
        .execute(&pool)
        .await
        .unwrap();
        let item = format!("demo/billing/terminal-{revision}");
        let task = store
            .submit(
                &human,
                seat,
                "Internal title",
                json!({"resource":item, "field":"status","value":"matched","expected_revision":0}),
                &format!("terminal-{revision}"),
            )
            .await
            .unwrap()
            .id;
        assert_eq!(
            store.fixture_step().await.unwrap(),
            Step::AwaitingApproval { task_id: task }
        );
        let proposal = store.detail(&admin, task).await.unwrap().review.unwrap();
        let inspect = |token: &str| {
            client
                .get(format!("{origin}/api/v1/tasks/{task}/review"))
                .bearer_auth(token)
                .send()
        };
        assert_eq!(inspect(&other).await.unwrap().status(), 404);
        let check = inspect(&seeded.admin_token).await.unwrap();
        assert_eq!(check.headers()["cache-control"], "private, no-store");
        let body: Value = check.error_for_status().unwrap().json().await.unwrap();
        let review = |digest: Option<&str>| session.review(&origin, task, digest);
        let view = review(None).output().await.unwrap();
        assert!(view.status.success());
        let output: Value = serde_json::from_slice(&view.stdout).unwrap();
        assert!(!output.to_string().contains("Internal title"));
        assert!(
            !review(Some(&"0".repeat(64)))
                .output()
                .await
                .unwrap()
                .status
                .success()
        );
        assert_eq!(
            store.detail(&admin, task).await.unwrap().task.state,
            "waiting_approval"
        );
        let result = review(Some(&proposal.digest)).output().await.unwrap();
        if revision == 1 {
            assert_eq!(output, body);
            assert_eq!(output["effect"], json!(proposal.effect));
            assert_eq!(output["digest"], proposal.digest);
            assert!(result.status.success());
            assert!(
                matches!(store.fixture_step().await.unwrap(), Step::Verified{task_id,..} if task_id == task)
            );
            assert_eq!(inspect(&seeded.admin_token).await.unwrap().status(), 404);
        } else {
            assert_eq!(body, json!({"status":"work_desk","task_id":task}));
            assert_eq!(
                output,
                json!({"status":"work_desk","task_id":task,"url":format!("{origin}/?task={task}")})
            );
            assert!(!result.status.success());
            assert!(result.stdout.is_empty());
            assert!(!String::from_utf8_lossy(&result.stderr).contains(&proposal.digest));
            assert!(
                store
                    .approve(&admin, proposal.id, &proposal.digest)
                    .await
                    .is_err()
            );
            let held = store.detail(&admin, task).await.unwrap();
            assert!(held.receipts.is_empty());
            assert_eq!(held.task.state, "waiting_approval");
        }
    }
    server.kill().await.unwrap();
}
