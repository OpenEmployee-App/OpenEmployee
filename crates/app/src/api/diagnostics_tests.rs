use super::*;
use openemployee_store::{CollectionGrant, KnowledgeHit};
use sqlx::PgPool;

struct Client {
    root: String,
    http: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Client {
    async fn new(store: &Store) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let app = router(store.clone(), None, crate::artifacts::Artifacts(None));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            root,
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            server,
        }
    }

    fn capture(&self, seat: Uuid, token: &str, minutes: i32) -> reqwest::RequestBuilder {
        self.http
            .post(format!("{}/seats/{seat}/diagnostics", self.root))
            .bearer_auth(token)
            .json(&json!({"minutes":minutes}))
    }

    async fn read(&self, task: Uuid, token: &str, status: StatusCode) -> Value {
        let reply = self
            .http
            .get(format!("{}/tasks/{task}/diagnostics", self.root))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), status);
        if status == StatusCode::OK {
            assert_eq!(reply.headers()[header::CACHE_CONTROL], "no-store");
            assert_eq!(
                reply.headers()[header::CONTENT_DISPOSITION],
                "attachment; filename=run-diagnostics.json"
            );
        }
        let raw = reply.text().await.unwrap();
        assert!(!raw.contains("DO_NOT_EXPORT") && !raw.contains(token));
        let body: Value = serde_json::from_str(&raw).unwrap();
        if status != StatusCode::OK {
            assert!(body.get("events").is_none());
            return Value::Null;
        }
        assert_eq!(body, json!({"task_id":task,"events":body["events"]}));
        for row in body["events"].as_array().unwrap() {
            let _: DateTime<Utc> = serde_json::from_value(row["at"].clone()).unwrap();
            assert_eq!(
                *row,
                json!({"event_seq":row["event_seq"].as_i64().unwrap(),
                "event":row["event"].as_str().unwrap(),"at":row["at"]})
            );
        }
        body["events"].clone()
    }
}

async fn log_private(pool: &PgPool, actor: Uuid, task: Uuid, event: &str) {
    sqlx::query("INSERT INTO history(actor_id,task_id,event,detail) VALUES ($1,$2,$3,$4)")
        .bind(actor)
        .bind(task)
        .bind(event)
        .bind(
            json!({"raw":"DO_NOT_EXPORT capture","credential":"DO_NOT_EXPORT fixture",
            "summary":"DO_NOT_EXPORT derivative"}),
        )
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn operators_only_stop_the_window_they_saw_and_download_the_named_seat(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let person = store.add_employee(&admin, "Lead").await.unwrap().id;
    let token = store.employee_session(&admin, person).await.unwrap();
    store
        .add_membership(&admin, person, team, "owner")
        .await
        .unwrap();
    let api = Client::new(&store).await;
    let path = format!("{}/seats/{seat}/diagnostics", api.root);
    let status = || api.http.get(&path).bearer_auth(&token).send();
    let stop = |tag: &str| {
        api.http
            .delete(&path)
            .bearer_auth(&token)
            .header(header::IF_MATCH, tag)
            .send()
    };
    let start = || {
        api.capture(seat, &token, 5)
            .header(header::IF_NONE_MATCH, "*")
            .send()
    };
    assert_eq!(
        status().await.unwrap().json::<Value>().await.unwrap(),
        json!({"active":null})
    );
    let first = start().await.unwrap();
    assert_eq!(first.status(), StatusCode::CREATED);
    assert_eq!(first.headers()[header::CACHE_CONTROL], "no-store");
    let first = first.json::<Value>().await.unwrap();
    assert_eq!(
        start().await.unwrap().status(),
        StatusCode::PRECONDITION_FAILED
    );
    let read = status().await.unwrap();
    assert_eq!(read.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        read.json::<Value>().await.unwrap(),
        json!({"active": first})
    );
    let next = api
        .capture(seat, &fixture.admin_token, 1)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        stop(&first["id"].to_string()).await.unwrap().status(),
        StatusCode::PRECONDITION_FAILED
    );
    assert_eq!(stop("*").await.unwrap().status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        status().await.unwrap().json::<Value>().await.unwrap(),
        json!({"active": next})
    );
    let task = store
        .submit(&admin, seat, "DO_NOT_EXPORT", json!({}), "guarded")
        .await
        .unwrap()
        .id;
    let download = format!("{}/tasks/{task}/diagnostics", api.root);
    let response = api
        .http
        .get(&download)
        .query(&[("seat", seat)])
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let tag = response.headers()[header::ETAG].clone();
    let check = |seat: Uuid| {
        api.http
            .head(&download)
            .query(&[("seat", seat)])
            .bearer_auth(&token)
            .header(header::IF_MATCH, &tag)
            .send()
    };
    assert_eq!(check(seat).await.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(
        check(fixture.seats[1]).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    log_private(&pool, admin.id(), task, "task.held").await;
    assert_eq!(
        check(seat).await.unwrap().status(),
        StatusCode::PRECONDITION_FAILED
    );
    assert_eq!(
        stop(&next["id"].to_string()).await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    store
        .add_membership(&admin, person, team, "reviewer")
        .await
        .unwrap();
    assert_eq!(status().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(start().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(
        stop(&next["id"].to_string()).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        api.read(task, &token, StatusCode::OK)
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
    store
        .add_membership(&admin, person, team, "member")
        .await
        .unwrap();
    assert_eq!(check(seat).await.unwrap().status(), StatusCode::NOT_FOUND);
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER(WHERE event='diagnostics.started'),
         count(*) FILTER(WHERE event='diagnostics.stopped'),
         count(*) FILTER(WHERE event='diagnostics.exported') FROM history",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (2, 1, 2));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn legacy_restore_discards_diagnostic_copies_and_requires_fresh_capture(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let old = &fixture.admin_token;
    let admin = store.authenticate(old).await.unwrap();
    let seat = fixture.seats[0];
    let api = Client::new(&store).await;
    let capture = async |token: &str| {
        let started = api.capture(seat, token, 30).send().await.unwrap();
        assert_eq!(started.status(), StatusCode::CREATED);
    };
    capture(old).await;
    let task = store
        .submit(&admin, seat, "DO_NOT_EXPORT task", json!({}), "snapshot")
        .await
        .unwrap()
        .id;
    // An older snapshot can contain both stopped and still active windows.
    capture(old).await;
    log_private(&pool, admin.id(), task, "task.held").await;
    assert_eq!(
        api.read(task, old, StatusCode::OK)
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let copies = || {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT (SELECT count(*) FROM diagnostic_windows),
                    (SELECT count(*) FROM run_diagnostics)",
        )
        .fetch_one(&pool)
    };
    let history = || {
        sqlx::query_scalar::<_, Value>(
            "SELECT jsonb_agg(to_jsonb(h) ORDER BY seq) FROM history h
             WHERE event IN ('diagnostics.started','diagnostics.exported','task.assigned','task.held')",
        )
        .fetch_one(&pool)
    };
    assert_eq!(copies().await.unwrap(), (2, 2));
    let original = history().await.unwrap();
    assert_eq!(original.as_array().unwrap().len(), 5);
    drop(api);
    crate::backup::pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    assert_eq!(copies().await.unwrap(), (0, 0));
    assert_eq!(history().await.unwrap(), original);
    let api = Client::new(&store).await;
    api.read(task, old, StatusCode::UNAUTHORIZED).await;
    let token = store.recovery_session(admin.id()).await.unwrap();
    let recovered = store.authenticate(&token).await.unwrap();
    assert_eq!(
        store.detail(&recovered, task).await.unwrap().task.state,
        "queued"
    );
    store.pause_seat(&recovered, seat, false).await.unwrap();
    let lease = store.claim().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), task);
    assert_eq!(api.read(task, &token, StatusCode::OK).await, json!([]));
    assert_eq!(copies().await.unwrap(), (0, 0));
    assert_eq!(
        api.capture(seat, &token, 1).send().await.unwrap().status(),
        StatusCode::CREATED
    );
    store.hold(&lease, "review").await.unwrap();
    let after = api.read(task, &token, StatusCode::OK).await;
    assert_eq!(after.as_array().unwrap().len(), 1);
    assert_eq!(after[0]["event"], "task.held");
    assert_eq!(copies().await.unwrap(), (1, 1));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn diagnostics_recheck_source_processor_and_viewer_on_download(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let (team, worker): (Uuid, Uuid) =
        sqlx::query_as("SELECT team_id,principal_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
    let person = store.add_employee(&admin, "Source owner").await.unwrap().id;
    store
        .add_membership(&admin, person, team, "owner")
        .await
        .unwrap();
    let token = store.employee_session(&admin, person).await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let api = Client::new(&store).await;
    let source = store
        .create_collection(&owner, Uuid::new_v4(), "DO_NOT_EXPORT title")
        .await
        .unwrap();
    let generation = store
        .set_collection_grant(
            &owner,
            source,
            1,
            worker,
            Some(CollectionGrant {
                principal_id: worker,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    store.publish_knowledge(&owner, source, 0,serde_json::from_value(json!({
        "external_id":"sensitive","source_revision":"version-1","title":"DO_NOT_EXPORT source",
        "authority":"procedure","records":[{"locator":"Terms","text":"DO_NOT_EXPORT original"}]
    })).unwrap()).await.unwrap();
    // This local profile is a policy record only; the test never calls a model.
    let model = store
        .register_model(
            &admin,
            serde_json::from_value(json!({
                "profile":{"label":"Offline","endpoint":"http://127.0.0.1:4179","model":"fixture",
                    "data":{"scope":"all_authorized"},"max_call_micros":0}
            }))
            .unwrap(),
            None,
        )
        .await
        .unwrap()
        .id;
    let response = api.capture(seat, &token, 5).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let task = store
        .submit(
            &admin,
            seat,
            "DO_NOT_EXPORT task",
            json!({"request":"DO_NOT_EXPORT request"}),
            "pinned",
        )
        .await
        .unwrap()
        .id;
    sqlx::query("UPDATE tasks SET pinned_model=$2 WHERE id=$1")
        .bind(task)
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();
    let lease = store.claim().await.unwrap().unwrap();
    let hits: Vec<KnowledgeHit> = sqlx::query_as(
        "SELECT *,content AS excerpt FROM readable_passages WHERE principal_id=$1 AND collection_id=$2")
        .bind(worker).bind(source).fetch_all(&pool).await.unwrap();
    assert_eq!(hits.len(), 1);
    store.pin_task_knowledge(&lease, &hits).await.unwrap();
    log_private(&pool, admin.id(), task, "content.detected").await;
    log_private(&pool, admin.id(), task, "DO_NOT_EXPORT unknown event").await;
    let events = api.read(task, &token, StatusCode::OK).await;
    assert_eq!(
        events
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["event"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["content.detected", "task.claimed", "task.assigned"]
    );
    let copy: Value =
        sqlx::query_scalar("SELECT jsonb_agg(to_jsonb(d)) FROM run_diagnostics d WHERE task_id=$1")
            .bind(task)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(copy.as_array().unwrap().len(), 3);
    assert!(!copy.to_string().contains("DO_NOT_EXPORT"));
    // Neither a company admin nor another team reviewer inherits this collection.
    api.read(task, &fixture.admin_token, StatusCode::NOT_FOUND)
        .await;
    let viewer = store.add_employee(&admin, "Colleague").await.unwrap().id;
    store
        .add_membership(&admin, viewer, team, "reviewer")
        .await
        .unwrap();
    let other = store.employee_session(&admin, viewer).await.unwrap();
    assert_eq!(
        api.capture(seat, &other, 1).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    api.read(task, &other, StatusCode::NOT_FOUND).await;
    store
        .add_membership(&admin, person, team, "member")
        .await
        .unwrap();
    api.read(task, &token, StatusCode::NOT_FOUND).await;
    store
        .add_membership(&admin, person, team, "reviewer")
        .await
        .unwrap();
    assert_eq!(api.read(task, &token, StatusCode::OK).await, events);

    // Keep ordinary search allowed while withdrawing this collection from the pinned processor.
    for (rule, status) in [
        (
            json!({"scope":"sources","names":["knowledge.search"]}),
            StatusCode::NOT_FOUND,
        ),
        (json!({"scope":"all_authorized"}), StatusCode::OK),
    ] {
        sqlx::query("UPDATE model_profiles SET profile=jsonb_set(profile,'{data}',$2) WHERE id=$1")
            .bind(model)
            .bind(rule)
            .execute(&pool)
            .await
            .unwrap();
        api.read(task, &token, status).await;
    }
    store
        .set_collection_grant(&owner, source, generation, worker, None)
        .await
        .unwrap();
    api.read(task, &token, StatusCode::NOT_FOUND).await;
    let logged: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT actor_id,detail FROM history WHERE task_id=$1 AND event='diagnostics.exported'",
    )
    .bind(task)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(logged, vec![(person, json!({})); 3]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn diagnostics_bound_the_trace_to_current_seat_interval_and_session(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let token = &fixture.admin_token;
    let api = Client::new(&store).await;
    let task = store
        .submit(&admin, seat, "DO_NOT_EXPORT task", json!({}), "first")
        .await
        .unwrap();
    // Assignment preceded capture. A second task and another seat are outside this download.
    for minutes in [0, 31] {
        assert_eq!(
            api.capture(seat, token, minutes)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let capture = api
        .capture(seat, token, 1)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let window: Value = capture.json().await.unwrap();
    let id: Uuid = serde_json::from_value(window["id"].clone()).unwrap();
    let started: DateTime<Utc> = serde_json::from_value(window["started_at"].clone()).unwrap();
    let expires: DateTime<Utc> = serde_json::from_value(window["expires_at"].clone()).unwrap();
    assert!((59..=60).contains(&(expires - started).num_seconds()));
    store
        .submit(&admin, seat, "Elsewhere", json!({}), "second")
        .await
        .unwrap();
    let other = store
        .submit(&admin, fixture.seats[1], "Other seat", json!({}), "third")
        .await
        .unwrap();
    log_private(&pool, admin.id(), task.id, "task.held").await;
    assert_eq!(api.read(other.id, token, StatusCode::OK).await, json!([]));
    let captured = api.read(task.id, token, StatusCode::OK).await;
    assert_eq!(captured.as_array().unwrap().len(), 1);
    assert_eq!(captured[0]["event"], "task.held");
    sqlx::query("UPDATE diagnostic_windows SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    log_private(&pool, admin.id(), task.id, "effect.rejected").await;
    assert_eq!(api.read(task.id, token, StatusCode::OK).await, captured);
    let destination = Uuid::new_v4();
    sqlx::query(
        "WITH agent AS (
        INSERT INTO principals (id,name,kind) VALUES ($1,'Backup worker','agent') RETURNING id
    ) INSERT INTO seats(id,team_id,principal_id,name,role,role_digest,mode)
      SELECT $2,s.team_id,agent.id,'Backup worker',s.role,s.role_digest,s.mode
      FROM seats s CROSS JOIN agent WHERE s.id=$3",
    )
    .bind(Uuid::new_v4())
    .bind(destination)
    .bind(seat)
    .execute(&pool)
    .await
    .unwrap();
    store
        .transfer(&admin, task.id, destination, task.revision)
        .await
        .unwrap();
    assert_eq!(api.read(task.id, token, StatusCode::OK).await, json!([]));
    api.capture(destination, token, 30)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    log_private(&pool, admin.id(), task.id, "task.claimed").await;
    let stop = api
        .http
        .delete(format!("{}/seats/{destination}/diagnostics", api.root))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(stop.status(), StatusCode::NO_CONTENT);
    log_private(&pool, admin.id(), task.id, "effect.verified").await;
    let events = api.read(task.id, token, StatusCode::OK).await;
    assert_eq!(events.as_array().unwrap().len(), 1);
    assert_eq!(events[0]["event"], "task.claimed");
    sqlx::query("UPDATE sessions SET expires_at=clock_timestamp() WHERE principal_id=$1")
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    api.read(task.id, token, StatusCode::UNAUTHORIZED).await;
}

async fn wait_for_diagnostic(blocker: &mut sqlx::PgConnection) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            sqlx::query("SELECT pg_stat_clear_snapshot()")
                .execute(&mut *blocker)
                .await
                .unwrap();
            if sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database()
                 AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *blocker)
            .await
            .unwrap()
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("diagnostic request never reached its lock");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn capture_waiting_past_sign_in_does_not_replace_an_active_window(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let api = Client::new(&store).await;
    let old = store
        .start_capture(&admin, seat, openemployee_store::Capture { minutes: 5 })
        .await
        .unwrap();
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM seats WHERE id=$1 FOR UPDATE")
        .bind(seat)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    let until: DateTime<Utc> = sqlx::query_scalar(
        "UPDATE sessions SET expires_at=clock_timestamp()+interval '2 seconds'
         WHERE principal_id=$1 RETURNING expires_at",
    )
    .bind(admin.id())
    .fetch_one(&pool)
    .await
    .unwrap();
    let expire = async {
        wait_for_diagnostic(&mut blocker).await;
        sqlx::query("SELECT pg_sleep_until($1)")
            .bind(until)
            .execute(&mut *blocker)
            .await
            .unwrap();
        blocker.commit().await.unwrap();
    };
    let (created, ()) = tokio::join!(api.capture(seat, &fixture.admin_token, 30).send(), expire);
    assert!(
        !created.unwrap().status().is_success(),
        "expired operator replaced the active capture"
    );
    let active: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM diagnostic_windows WHERE seat_id=$1 AND stopped_at IS NULL",
    )
    .bind(seat)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(active, [old.id]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn diagnostics_recheck_the_reviewer_after_waiting_for_the_trace(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let person = store.add_employee(&admin, "Reviewer").await.unwrap().id;
    store
        .add_membership(&admin, person, team, "reviewer")
        .await
        .unwrap();
    let token = store.employee_session(&admin, person).await.unwrap();
    let api = Client::new(&store).await;
    api.capture(seat, &fixture.admin_token, 5)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let task = store
        .submit(&admin, seat, "Queued", json!({}), "waiting")
        .await
        .unwrap()
        .id;
    assert_eq!(
        api.read(task, &token, StatusCode::OK).await[0]["event"],
        "task.assigned"
    );

    for lock in [
        "LOCK TABLE run_diagnostics IN ACCESS EXCLUSIVE MODE",
        "LOCK TABLE history IN SHARE MODE",
    ] {
        store
            .add_membership(&admin, person, team, "reviewer")
            .await
            .unwrap();
        let mut blocker = pool.begin().await.unwrap();
        sqlx::query(lock).execute(&mut *blocker).await.unwrap();
        let withdraw = async {
            wait_for_diagnostic(&mut blocker).await;
            sqlx::query(
                "UPDATE memberships SET role='member' WHERE principal_id=$1 AND team_id=$2",
            )
            .bind(person)
            .bind(team)
            .execute(&mut *blocker)
            .await
            .unwrap();
            blocker.commit().await.unwrap();
        };
        let _ = tokio::join!(api.read(task, &token, StatusCode::NOT_FOUND), withdraw);
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM history WHERE task_id=$1 AND event='diagnostics.exported'",
    )
    .bind(task)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 1);
}
