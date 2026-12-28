use super::*;

mod mapping;

const WORKSPACE: &str = "24ff4b15-8c15-46f5-953d-5a7cb32a890a";
const READER: &str = "4f6944a8-de76-4896-828f-34a909bb6cb2";
const TEAM: &str = "cdee3345-cda0-4f16-bef6-90df00828d2d";
const ITEM: &str = "9f37ad9f-062d-4c87-8acd-e4d4dbcbb422";
const USER: &str = "10fef14c-7cab-4884-9a42-c80f36584ed6";
const NEXT: &str = "b898de98-a3a1-4172-a177-9e8749b97aa7";
const UNMAPPED: &str = "ee197583-2fe3-4dbc-94c4-cdbf266edb75";

fn scope(f: &Fixture) -> Value {
    json!({"workspace_id":WORKSPACE,"reader_id":READER,"team_id":TEAM,"local_team":f.team,"team_key":"OPS"})
}

fn payload() -> Value {
    json!({"data":{
        "viewer":{"id":READER,"isMe":true,"active":true,"app":false,"organization":{"id":WORKSPACE}},
        "issue":{"id":ITEM,"identifier":"OPS-7","title":"Private client document","updatedAt":"2026-12-12T08:30:45.231Z",
            "archivedAt":null, "team":{"id":TEAM,"key":"OPS","archivedAt":null,"organization":{"id":WORKSPACE}},
            "state":{"id":"766c0f34-1614-40da-bbe3-a9fd35cce475","type":"started"},
            "assignee":{"id":USER,"active":true,"app":false,"organization":{"id":WORKSPACE}}
        }
    }})
}

async fn graphql(
    State((site, pool)): State<(Shared, sqlx::PgPool)>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> Response {
    authenticated_call(&headers);
    assert_eq!(headers["cache-control"], "no-cache");
    let text = request["query"].as_str().unwrap();
    assert!(
        text.starts_with("query ") && !text.contains("mutation") && !text.contains("description")
    );
    let (mode, mut body) = {
        let mut s = site.lock().unwrap();
        s.reads += 1;
        let operation = text.split_once(' ').unwrap().1.split_once('(').unwrap().0;
        s.recent.push(operation.to_owned());
        (s.problem, s.item.clone().unwrap())
    };
    if text.starts_with("query OpenEmployeeAssignmentScope(") {
        assert_eq!(request["variables"], json!({"id":TEAM}));
        body["data"]["team"] = body["data"]["issue"]["team"].clone();
        body["data"].as_object_mut().unwrap().remove("issue");
    } else {
        assert_eq!(request["variables"], json!({"id":"OPS-7"}));
        if text.starts_with("query OpenEmployeeAssignmentOwner(") {
            assert!(!text.contains("title") && !text.contains("updatedAt"));
            let item = body["data"]["issue"].as_object_mut().unwrap();
            item.remove("title");
            item.remove("updatedAt");
        } else {
            assert!(text.starts_with("query OpenEmployeeAssignmentReview("));
            assert!(text.contains("title") && text.contains("updatedAt"));
        }
    }
    match mode {
        "throttle" => body["errors"] = json!([{"extensions":{"code":"RATELIMITED"}}]),
        "throttle-400" => {
            return (
                StatusCode::BAD_REQUEST,
                [("Retry-After", "300")],
                Json(json!({"errors":[{"extensions":{"code":"RATELIMITED"}}]})),
            )
                .into_response();
        }
        "other-400" => {
            return (
                StatusCode::BAD_REQUEST,
                [("Retry-After", "300")],
                Json(json!({"errors":[{"extensions":{"code":"BAD_USER_INPUT"}}]})),
            )
                .into_response();
        }
        "throttle-429" => {
            return (StatusCode::TOO_MANY_REQUESTS, [("Retry-After", "300")]).into_response();
        }
        "partial" => return (StatusCode::PARTIAL_CONTENT, Json(body)).into_response(),
        "withdraw" => {
            sqlx::query("DELETE FROM request_allowlist")
                .execute(&pool)
                .await
                .unwrap();
        }
        "change-reader" => {
            sqlx::query("UPDATE connections SET secret=NULL WHERE provider='linear'")
                .execute(&pool)
                .await
                .unwrap();
        }
        _ => {}
    }
    Json(body).into_response()
}

async fn setup(pool: sqlx::PgPool) -> Fixture {
    let site = Shared::default();
    site.lock().unwrap().item = Some(payload());
    let router = Router::new()
        .route("/graphql", post(graphql))
        .with_state((site.clone(), pool.clone()));
    jira::prepare(pool, site, router, Preset::Linear, "", USER).await
}

async fn setup_request(
    f: &Fixture,
    token: &str,
    expected: Option<&Value>,
    status: StatusCode,
) -> Value {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let endpoint = format!(
        "{}/connections/{}/linear-assignment",
        f.url.trim_end_matches("/issue-imports"),
        f.run.connection
    );
    let request = if let Some(scope) = expected {
        http.post(endpoint).json(scope)
    } else {
        http.get(endpoint)
    };
    let response = request.bearer_auth(token).send().await.unwrap();
    assert_eq!(response.status(), status);
    let content = response.text().await.unwrap();
    assert!(!content.contains(TOKEN) && !content.contains("Private"));
    serde_json::from_str(&content).unwrap()
}

async fn activate(f: &Fixture) -> String {
    let admin = f
        .run
        .store
        .recovery_session(f.run.admin.id())
        .await
        .unwrap();
    let binding = scope(f);
    assert_eq!(
        setup_request(f, &admin, Some(&binding), StatusCode::OK).await,
        binding
    );
    assert_eq!(
        setup_request(f, &admin, None, StatusCode::OK).await,
        binding
    );
    admin
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn linear_reader_catalog_is_local_admin_only_and_excludes_retired_scopes(pool: sqlx::PgPool) {
    let f = setup(pool.clone()).await;
    let admin = f
        .run
        .store
        .recovery_session(f.run.admin.id())
        .await
        .unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!(
        "{}/connections/linear-assignments",
        f.url.trim_end_matches("/issue-imports")
    );
    let request =
        |query: &str, token: &str| http.get(format!("{url}{query}")).bearer_auth(token).send();
    for (query, token, expected) in [
        ("", &f.token, StatusCode::FORBIDDEN),
        ("?after=invalid", &admin, StatusCode::BAD_REQUEST),
        ("?other=invalid", &admin, StatusCode::BAD_REQUEST),
    ] {
        let response = request(query, token).await.unwrap();
        assert_eq!(response.status(), expected);
        assert_eq!(response.headers()["cache-control"], "private, no-store");
    }
    let check = |state: Option<bool>| {
        let pending = request("", &admin);
        let f = &f;
        async move {
            let response = pending.await.unwrap().error_for_status().unwrap();
            assert_eq!(response.headers()["cache-control"], "private, no-store");
            let items: Vec<Value> = state
                .into_iter()
                .map(|bound| {
                    json!({
                        "id":f.run.connection, "label":"linear", "local_team":f.team,
                        "team":"Operations", "bound":bound, "waiting":false
                    })
                })
                .collect();
            assert_eq!(
                response.json::<Value>().await.unwrap(),
                json!({"actor_id":f.run.admin.id(),"items":items,"next_after":null})
            );
        }
    };
    check(Some(false)).await;
    assert_eq!(f.site.lock().unwrap().reads, 0);
    setup_request(&f, &admin, Some(&scope(&f)), StatusCode::OK).await;
    check(Some(true)).await;
    for enabled in [false, true] {
        sqlx::query("UPDATE connections SET enabled=$1 WHERE id=$2")
            .bind(enabled)
            .bind(f.run.connection)
            .execute(&pool)
            .await
            .unwrap();
        check(None).await;
    }
    assert_eq!(f.site.lock().unwrap().reads, 1);
}

async fn preview(f: &Fixture) -> Value {
    let response = f.send(&f.draft(), StatusCode::OK).await;
    assert_eq!(response["status"], "review");
    assert_eq!(response["linear"], scope(f));
    assert_eq!(response["assignee"], USER);
    assert_eq!(response["issue_id"], ITEM);
    json!({"action":"confirm","review":response["review"],"digest":response["digest"]})
}

async fn ordinary(f: &Fixture) -> (Uuid, openemployee_store::Track) {
    let prior = f
        .run
        .store
        .submit(
            &f.run.admin,
            f.seat,
            "Ordinary assignment",
            json!({}),
            "ordinary-linear-task",
        )
        .await
        .unwrap();
    (
        prior.id,
        openemployee_store::Track {
            revision: prior.revision,
            connection: f.run.connection,
            resource: "OPS-7".into(),
            confirm_upstream_id: None,
        },
    )
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn linear_setup_does_not_override_an_intervening_manual_link(pool: sqlx::PgPool) {
    let f = setup(pool).await;
    let (store, admin) = (&f.run.store, &f.run.admin);
    let (task, link) = ordinary(&f).await;
    assert_eq!(store.tracker_choices(admin, task).await.unwrap().len(), 1);
    // Preparation performs only local checks. No credential goes to these hosts.
    let point_to = |endpoint: &'static str| {
        sqlx::query("UPDATE connections SET endpoint=$1 WHERE id=$2")
            .bind(endpoint)
            .bind(f.run.connection)
            .execute(store.postgres())
    };
    let prepare = || {
        store.prepare_linear_scope(
            admin,
            f.run.connection,
            serde_json::from_value(scope(&f)).unwrap(),
        )
    };
    for endpoint in [
        "https://api.linear.app.example.org",
        "https://api.linear.app/graphql",
        "https://api.linear.app:444",
        "https://api.linear.app?org=other",
    ] {
        point_to(endpoint).await.unwrap();
        assert!(matches!(
            prepare().await,
            Err(openemployee_store::Error::Denied)
        ));
    }
    point_to("https://api.linear.app").await.unwrap();
    let setup = prepare().await.unwrap();
    store.link_tracker(admin, task, link).await.unwrap();
    assert!(matches!(
        store.save_linear_scope(admin, setup).await,
        Err(openemployee_store::Error::Conflict(_))
    ));
    assert!(matches!(
        store.linear_scope(admin, f.run.connection).await,
        Err(openemployee_store::Error::NotFound)
    ));
    assert!(
        store
            .claim_tracker(task)
            .await
            .unwrap()
            .unwrap()
            .linear_scope()
            .is_none()
    );
    assert!(f.choices().await.as_array().unwrap().is_empty());
    assert_eq!(f.site.lock().unwrap().reads, 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn withdrawing_the_read_binding_stops_the_worker_before_the_next_poll(pool: sqlx::PgPool) {
    let f = setup(pool.clone()).await;
    activate(&f).await;
    let decision = preview(&f).await;
    let receipt = f.send(&decision, StatusCode::OK).await;
    let task = serde_json::from_value(receipt["task_id"].clone()).unwrap();
    let (store, admin) = (&f.run.store, &f.run.admin);
    let poll = || {
        f.run
            .runtime
            .poll_trackers(store, Some(Arc::new(f.run.key.clone())))
    };
    poll().await.unwrap();
    let worker = store.claim_live().await.unwrap().unwrap();
    assert_eq!(worker.task_id(), task);
    let reads = f.site.lock().unwrap().reads;
    sqlx::query("UPDATE tracker_links SET next_sync_at=now() WHERE task_id=$1")
        .bind(task)
        .execute(&pool)
        .await
        .unwrap();
    let stale = store.claim_tracker(task).await.unwrap().unwrap();
    let (binding, sqlx::types::Json(grant)): (Uuid, sqlx::types::Json<Grant>) =
        sqlx::query_as("SELECT binding_id,grant_spec FROM grants WHERE seat_id=$1")
            .bind(f.seat)
            .fetch_one(&pool)
            .await
            .unwrap();
    // Another binding for the same resource was never granted to this worker.
    let other = store.allow_binding(admin, f.team, grant).await.unwrap();
    store
        .revoke(admin, Revocable::Binding, other)
        .await
        .unwrap();
    assert!(store.pending_proposal(&worker).await.is_ok());
    store
        .revoke(admin, Revocable::Binding, binding)
        .await
        .unwrap();
    assert!(store.pending_proposal(&worker).await.is_err());
    assert!(
        store
            .observe_tracker(stale, ITEM, Some(USER.into()))
            .await
            .is_err()
    );
    poll().await.unwrap();
    let health = store.tracker_health(admin, task).await.unwrap().unwrap();
    assert!(!health.fresh);
    assert_eq!(health.last_failure.as_deref(), Some("unauthorized"));
    assert_eq!(f.site.lock().unwrap().reads, reads);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn remapped_actor_fences_worker_and_in_flight_poll_without_erasing_retry_delay(
    pool: sqlx::PgPool,
) {
    let f = setup(pool.clone()).await;
    activate(&f).await;
    let decision = preview(&f).await;
    let receipt = f.send(&decision, StatusCode::OK).await;
    let task = serde_json::from_value(receipt["task_id"].clone()).unwrap();
    let (store, admin) = (&f.run.store, &f.run.admin);
    let poll = || {
        f.run
            .runtime
            .poll_trackers(store, Some(Arc::new(f.run.key.clone())))
    };
    poll().await.unwrap();
    let worker = store.claim_live().await.unwrap().unwrap();
    assert_eq!(worker.task_id(), task);
    let due = || {
        sqlx::query("UPDATE tracker_links SET next_sync_at=now() WHERE task_id=$1")
            .bind(task)
            .execute(&pool)
    };
    due().await.unwrap();
    let stale = store.claim_tracker(task).await.unwrap().unwrap();
    let next = f.successor(admin, NEXT).await;
    let bind = |seat_id| {
        store.bind_tracker_assignee(
            admin,
            f.run.connection,
            TrackerBinding {
                external_actor: USER.into(),
                seat_id,
            },
        )
    };
    // Mapping an unrelated actor and retrying the same mapping are both harmless.
    bind(f.seat).await.unwrap();
    assert!(store.pending_proposal(&worker).await.is_ok());
    bind(next).await.unwrap();
    assert!(store.pending_proposal(&worker).await.is_err());
    assert!(
        store
            .observe_tracker(stale, ITEM, Some(USER.into()))
            .await
            .is_err()
    );
    let health = || store.tracker_health(admin, task);
    assert!(!health().await.unwrap().unwrap().fresh);
    poll().await.unwrap();
    assert_eq!(store.detail(admin, task).await.unwrap().task.seat_id, next);
    assert!(store.pending_proposal(&worker).await.is_err());

    due().await.unwrap();
    let check = store.claim_tracker(task).await.unwrap().unwrap();
    store
        .tracker_failed(
            check,
            openemployee_store::TrackerFailure::Unavailable,
            Some(600),
        )
        .await
        .unwrap();
    let delayed = health().await.unwrap().unwrap();
    assert!(delayed.fresh);
    bind(f.seat).await.unwrap();
    let blocked = health().await.unwrap().unwrap();
    assert!(!blocked.fresh);
    assert_eq!(delayed.next_sync_at, blocked.next_sync_at);
    assert!(store.claim_tracker(task).await.unwrap().is_none());
    assert!(store.claim_live().await.unwrap().is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn linear_restores_receipts_but_never_reuses_ownership_or_connection_authority(
    pool: sqlx::PgPool,
) {
    let mut f = setup(pool.clone()).await;
    activate(&f).await;
    let pending = preview(&f).await;
    let confirmation = preview(&f).await;
    let (receipt, retry) = tokio::join!(
        f.send(&confirmation, StatusCode::OK),
        f.send(&confirmation, StatusCode::OK)
    );
    assert_eq!(receipt, retry);
    let id: Uuid = serde_json::from_value(receipt["task_id"].clone()).unwrap();
    let reads = f.site.lock().unwrap().reads;
    f.server.abort();
    (f.url, f.server) = server(&f.run).await;
    assert_eq!(f.send(&confirmation, StatusCode::OK).await, receipt);
    let store = &f.run.store;
    let rows: Vec<Value> = sqlx::query_scalar("SELECT input FROM tasks WHERE requester_id=$1")
        .bind(f.person)
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            json!({"request":"Review the assigned issue.","tracker":{"connection":f.run.connection,"number":"OPS-7"}})
        ]
    );
    let old = store.claim_tracker(id).await.unwrap().unwrap();
    assert!(old.linear_scope().is_some());
    crate::backup::pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    let token = store.recovery_session(f.run.admin.id()).await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    f.token = store.employee_session(&admin, f.person).await.unwrap();
    store.pause_seat(&admin, f.seat, false).await.unwrap();
    f.send(&pending, StatusCode::CONFLICT).await;
    assert_eq!(f.send(&confirmation, StatusCode::OK).await, receipt);
    assert_eq!(f.site.lock().unwrap().reads, reads);
    assert!(
        store
            .observe_tracker(old, ITEM, Some(USER.to_owned()))
            .await
            .is_err()
    );
    assert!(store.claim_live().await.unwrap().is_none());

    let again = || {
        sqlx::query("UPDATE tracker_links SET next_sync_at=clock_timestamp() WHERE task_id=$1")
            .bind(id)
            .execute(&pool)
    };
    let poll = || {
        f.run
            .runtime
            .poll_trackers(store, Some(Arc::new(f.run.key.clone())))
    };
    let wrong = |field: &str| {
        let mut bad = payload();
        *bad.pointer_mut(field).unwrap() = json!(UNMAPPED);
        f.site.lock().unwrap().item = Some(bad);
    };
    for path in ["/data/viewer/id", "/data/issue/team/id", "/data/issue/id"] {
        wrong(path);
        again().await.unwrap();
        poll().await.unwrap();
        let link = store.tracker_health(&admin, id).await.unwrap().unwrap();
        assert!(!link.fresh);
        assert_eq!(link.upstream_id.as_deref(), Some(ITEM));
        assert_eq!(link.upstream_assignee.as_deref(), Some(USER));
        assert!(store.claim_live().await.unwrap().is_none());
    }
    f.site.lock().unwrap().item = Some(payload());
    again().await.unwrap();
    poll().await.unwrap();
    let old = store.claim_live().await.unwrap().unwrap();
    assert_eq!(old.task_id(), id);
    let promise = store
        .create_commitment(
            &admin,
            id,
            "Confirm delivery",
            chrono::Utc::now() + chrono::Duration::hours(1),
        )
        .await
        .unwrap();
    let successor = f.successor(&admin, NEXT).await;
    let assign = |actor: &str| {
        let mut item = payload();
        item["data"]["issue"]["assignee"]["id"] = json!(actor);
        f.site.lock().unwrap().item = Some(item);
    };
    assign(NEXT);
    again().await.unwrap();
    poll().await.unwrap();
    assert!(store.pending_proposal(&old).await.is_err());
    assert_eq!(
        store.detail(&admin, id).await.unwrap().task.seat_id,
        successor
    );
    assign(UNMAPPED);
    again().await.unwrap();
    poll().await.unwrap();
    let held = store.detail(&admin, id).await.unwrap().task;
    assert_eq!(held.state, "waiting");
    assert!(store.claim_live().await.unwrap().is_none());
    again().await.unwrap();
    poll().await.unwrap();
    assert_eq!(
        store.detail(&admin, id).await.unwrap().task.revision,
        held.revision
    );
    let promises = store.commitments(&admin).await.unwrap();
    assert_eq!((promises[0].id, promises[0].seat_id), (promise.id, f.seat));
    assert!(
        f.site.lock().unwrap().recent[reads..]
            .iter()
            .all(|op| op == "OpenEmployeeAssignmentOwner")
    );
    assign(USER);
    again().await.unwrap();
    poll().await.unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    again().await.unwrap();
    let pending_poll = store.claim_tracker(id).await.unwrap().unwrap();
    store
        .revoke(&admin, Revocable::Connection, f.run.connection)
        .await
        .unwrap();
    assert!(store.pending_proposal(&lease).await.is_err());
    assert!(
        store
            .observe_tracker(pending_poll, ITEM, Some(USER.into()))
            .await
            .is_err()
    );
    setup_request(&f, &token, None, StatusCode::FORBIDDEN).await;
    assert!(f.choices().await.as_array().unwrap().is_empty());
    let final_link = store.tracker_health(&admin, id).await.unwrap().unwrap();
    assert!(!final_link.fresh && final_link.suspended);
    assert_eq!(final_link.last_failure.as_deref(), Some("unauthorized"));
    again().await.unwrap();
    assert!(store.due_trackers().await.unwrap().is_empty());
    assert!(store.claim_tracker(id).await.unwrap().is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn linear_rechecks_reader_team_and_version_on_confirmation(pool: sqlx::PgPool) {
    let f = setup(pool.clone()).await;
    activate(&f).await;
    let confirm = preview(&f).await;
    for (path, value) in [
        ("/data/viewer/id", json!(NEXT)),
        ("/data/viewer/organization/id", json!(NEXT)),
        ("/data/issue/id", json!(NEXT)),
        ("/data/issue/identifier", json!("OPS-8")),
        ("/data/issue/team/id", json!(NEXT)),
        ("/data/issue/team/key", json!("ENG")),
        ("/data/issue/team/organization/id", json!(NEXT)),
        ("/data/issue/state/type", json!("completed")),
        ("/data/issue/state/id", json!(NEXT)),
        ("/data/issue/archivedAt", json!("2026-10-05T00:00:00Z")),
        ("/data/issue/updatedAt", json!("2026-10-05T00:00:00Z")),
        ("/data/issue/title", json!("Changed")),
        ("/data/issue/assignee", Value::Null),
        ("/data/issue/assignee/id", json!(NEXT)),
        ("/data/issue/assignee/active", json!(false)),
        ("/data/issue/assignee/app", json!(true)),
        ("/data/issue/assignee/organization/id", json!(NEXT)),
    ] {
        let mut body = payload();
        *body.pointer_mut(path).unwrap() = value;
        f.site.lock().unwrap().item = Some(body);
        f.send(&confirm, StatusCode::CONFLICT).await;
    }
    let mut incomplete = payload();
    incomplete["errors"] = json!([{"message":"Private upstream error"}]);
    f.site.lock().unwrap().item = Some(incomplete);
    f.send(&confirm, StatusCode::CONFLICT).await;
    f.site.lock().unwrap().item = Some(payload());
    for mode in ["partial", "throttle"] {
        f.site.lock().unwrap().problem = mode;
        f.send(&confirm, StatusCode::CONFLICT).await;
    }
    let reads = f.site.lock().unwrap().reads;
    f.send(&confirm, StatusCode::CONFLICT).await;
    assert_eq!(reads, f.site.lock().unwrap().reads);
    sqlx::query("UPDATE connections SET tracker_retry_at=NULL WHERE id=$1")
        .bind(f.run.connection)
        .execute(&pool)
        .await
        .unwrap();
    f.site.lock().unwrap().problem = "withdraw";
    f.send(&confirm, StatusCode::FORBIDDEN).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tracker_links")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn linear_requires_verified_admin_binding_before_issue_reads(pool: sqlx::PgPool) {
    let f = setup(pool.clone()).await;
    let admin = f
        .run
        .store
        .recovery_session(f.run.admin.id())
        .await
        .unwrap();
    let binding = scope(&f);
    let (manual_task, manual) = ordinary(&f).await;
    let manual_choices = || f.run.store.tracker_choices(&f.run.admin, manual_task);
    assert_eq!(manual_choices().await.unwrap().len(), 1);
    assert_eq!(f.choices().await, json!([]));
    f.send(&f.draft(), StatusCode::FORBIDDEN).await;
    setup_request(&f, &f.token, Some(&binding), StatusCode::FORBIDDEN).await;
    setup_request(&f, &f.token, None, StatusCode::FORBIDDEN).await;
    setup_request(&f, &admin, None, StatusCode::NOT_FOUND).await;
    let mut wrong = binding.clone();
    wrong["local_team"] = json!(Uuid::new_v4());
    setup_request(&f, &admin, Some(&wrong), StatusCode::FORBIDDEN).await;
    assert_eq!(f.site.lock().unwrap().reads, 0);
    for (path, value) in [
        ("/data/viewer/id", json!(NEXT)),
        ("/data/viewer/isMe", json!(false)),
        ("/data/viewer/active", json!(false)),
        ("/data/viewer/app", json!(true)),
        ("/data/viewer/organization/id", json!(NEXT)),
        ("/data/issue/team/id", json!(NEXT)),
        ("/data/issue/team/key", json!("ANOTHER")),
        ("/data/issue/team/organization/id", json!(NEXT)),
        ("/data/issue/team/archivedAt", json!("2024-12-31T00:00:00Z")),
    ] {
        let mut body = payload();
        *body.pointer_mut(path).unwrap() = value;
        f.site.lock().unwrap().item = Some(body);
        setup_request(&f, &admin, Some(&binding), StatusCode::CONFLICT).await;
    }
    f.site.lock().unwrap().item = Some(payload());
    assert_eq!(
        setup_request(&f, &admin, Some(&binding), StatusCode::OK).await,
        binding
    );
    assert_eq!(
        setup_request(&f, &admin, Some(&binding), StatusCode::OK).await,
        binding
    );
    let reads = f.site.lock().unwrap().reads;
    let mut other = binding.clone();
    assert!(manual_choices().await.unwrap().is_empty());
    assert!(matches!(
        f.run
            .store
            .link_tracker(&f.run.admin, manual_task, manual)
            .await,
        Err(openemployee_store::Error::Conflict(_))
    ));
    other["reader_id"] = json!(NEXT);
    setup_request(&f, &admin, Some(&other), StatusCode::CONFLICT).await;
    assert_eq!(
        setup_request(&f, &admin, None, StatusCode::OK).await,
        binding
    );
    assert_eq!(
        f.choices().await,
        json!([{"connection":f.run.connection,"label":"linear","number":"OPS-7","linear":binding}])
    );
    let mut wrong = f.draft();
    wrong["draft"]["number"] = json!("ENG-7");
    f.send(&wrong, StatusCode::FORBIDDEN).await;
    assert_eq!(f.site.lock().unwrap().reads, reads);
    f.site.lock().unwrap().problem = "other-400";
    setup_request(&f, &admin, Some(&binding), StatusCode::CONFLICT).await;
    assert_eq!(f.choices().await.as_array().unwrap().len(), 1);
    for mode in ["throttle-400", "throttle-429", "throttle"] {
        f.site.lock().unwrap().problem = mode;
        setup_request(&f, &admin, Some(&binding), StatusCode::CONFLICT).await;
        let reads = f.site.lock().unwrap().reads;
        setup_request(&f, &admin, Some(&binding), StatusCode::CONFLICT).await;
        f.send(&f.draft(), StatusCode::CONFLICT).await;
        assert_eq!(f.choices().await, json!([]));
        assert_eq!(f.site.lock().unwrap().reads, reads);
        let delay: f64 = sqlx::query_scalar(
            "SELECT extract(epoch FROM tracker_retry_at-clock_timestamp())::double precision
             FROM connections WHERE id=$1",
        )
        .bind(f.run.connection)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(delay > if mode == "throttle" { 0.0 } else { 240.0 });
        sqlx::query("UPDATE connections SET tracker_retry_at=NULL WHERE id=$1")
            .bind(f.run.connection)
            .execute(&pool)
            .await
            .unwrap();
    }
    f.site.lock().unwrap().problem = "";
    let decision = preview(&f).await;
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT secret FROM connections WHERE id=$1")
        .bind(f.run.connection)
        .fetch_one(&pool)
        .await
        .unwrap();
    f.site.lock().unwrap().problem = "change-reader";
    f.send(&decision, StatusCode::FORBIDDEN).await;
    setup_request(&f, &admin, None, StatusCode::FORBIDDEN).await;
    assert_eq!(f.choices().await, json!([]));
    // Restoring the previous credential does not revive its old assignment authority.
    sqlx::query("UPDATE connections SET secret=$1 WHERE id=$2")
        .bind(sealed)
        .bind(f.run.connection)
        .execute(&pool)
        .await
        .unwrap();
    let reads = f.site.lock().unwrap().reads;
    setup_request(&f, &admin, Some(&binding), StatusCode::FORBIDDEN).await;
    assert!(manual_choices().await.unwrap().is_empty());
    f.send(&decision, StatusCode::FORBIDDEN).await;
    assert_eq!(f.choices().await, json!([]));
    assert_eq!(f.site.lock().unwrap().reads, reads);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tracker_links")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}
