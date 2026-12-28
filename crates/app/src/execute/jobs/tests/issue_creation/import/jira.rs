use super::*;

const SITE: &str = "9f37ad9f-062d-4c87-8acd-e4d4dbcbb422";
const KEY: &str = "OPS-7";
const USER: &str = "worker:41";
const OTHER: &str = "worker:42";

async fn issue(
    State((site, pool)): State<(Shared, sqlx::PgPool)>,
    headers: HeaderMap,
    uri: OriginalUri,
) -> Response {
    authenticated_call(&headers);
    assert_eq!(headers["cache-control"], "no-cache");
    let (problem, item) = {
        let mut s = site.lock().unwrap();
        s.reads += 1;
        let query = uri.query().unwrap();
        assert!(matches!(
            query,
            "fields=assignee"
                | "fields=project%2Csummary%2Cupdated%2Cassignee%2Cstatus%2Cresolution"
        ));
        s.recent.push(query.to_owned());
        (s.problem, s.item.clone().unwrap())
    };
    match problem {
        "partial" => return (StatusCode::PARTIAL_CONTENT, Json(item)).into_response(),
        "throttle" => {
            return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "90")]).into_response();
        }
        "revoke-reviewer" => {
            sqlx::query("DELETE FROM memberships WHERE role='reviewer'")
                .execute(&pool)
                .await
                .unwrap();
        }
        "revoke-grant" => {
            sqlx::query("UPDATE grants SET revoked_at=clock_timestamp() WHERE grant_spec->>'resource'='OPS-7'")
              .execute(&pool).await.unwrap();
        }
        _ => {}
    }
    if uri.query() == Some("fields=assignee") {
        return Json(json!({"id":item["id"],"key":item["key"],
            "fields":{"assignee":item["fields"]["assignee"]}}))
        .into_response();
    }
    Json(item).into_response()
}

async fn setup(pool: sqlx::PgPool) -> Fixture {
    let site = Shared::default();
    site.lock().unwrap().item = Some(json!({"id":"671","key":KEY,"fields":{
        "project":{"key":"OPS","id":"10003"},"updated":"2026-11-05T09:00:00.000+0000",
        "status":{"id":"123","statusCategory":{"key":"indeterminate"}},"resolution":null,
        "summary":"Private Jira issue","description":"Private company comments",
        "assignee":{"accountId":USER,"accountType":"atlassian","active":true,"displayName":"Private directory name"}
    }}));
    let base = format!("/ex/jira/{SITE}");
    let router = Router::new()
        .route(&format!("{base}/rest/api/3/issue/{KEY}"), get(issue))
        .with_state((site.clone(), pool.clone()));
    prepare(pool, site, router, Preset::JiraCloud, &base, USER).await
}

pub(super) async fn prepare(
    pool: sqlx::PgPool,
    site: Shared,
    router: Router,
    preset: Preset,
    base: &str,
    actor: &str,
) -> Fixture {
    let mut role: RolePack = serde_json::from_str(include_str!(
        "../../../../../../../../fixtures/roles/operations.json"
    ))
    .unwrap();
    role.capabilities = vec!["tracker.issue.read".into()];
    let run = Run::start(
        pool.clone(),
        router,
        preset,
        base,
        &serde_json::to_string(&role).unwrap(),
        KEY,
        json!([]),
    )
    .await;
    // The generic job harness seeds a task independent of this import.
    sqlx::query("UPDATE tasks SET state='closed' WHERE id=$1")
        .bind(run.task)
        .execute(&pool)
        .await
        .unwrap();
    Fixture::with_tracker(run, site, KEY, actor).await
}

async fn preview(f: &Fixture) -> Value {
    let body = f.send(&f.draft(), StatusCode::OK).await;
    assert_eq!(body["status"], "review");
    assert_eq!(body["issue_id"], "671");
    assert_eq!(body["assignee"], USER);
    assert_eq!(body["jira_cloud_id"], SITE);
    assert_eq!(body["project"], "OPS");
    assert!(body.get("repository").is_none());
    json!({"action":"confirm","review":body["review"],"digest":body["digest"]})
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn jira_cooldown_and_existing_numeric_link_prevent_a_duplicate(pool: sqlx::PgPool) {
    let f = setup(pool.clone()).await;
    for (key, status) in [
        ("OPS-07", StatusCode::UNPROCESSABLE_ENTITY),
        ("ops-7", StatusCode::UNPROCESSABLE_ENTITY),
        ("OPS-8", StatusCode::FORBIDDEN),
        ("671", StatusCode::FORBIDDEN),
    ] {
        let mut draft = f.draft();
        draft["draft"]["number"] = json!(key);
        f.send(&draft, status).await;
    }
    assert_eq!(f.site.lock().unwrap().reads, 0);
    let confirm = preview(&f).await;
    f.site.lock().unwrap().problem = "throttle";
    f.send(&confirm, StatusCode::CONFLICT).await;
    f.site.lock().unwrap().problem = "";
    assert_eq!(f.choices().await, json!([]));
    f.send(&confirm, StatusCode::CONFLICT).await;
    assert_eq!(f.site.lock().unwrap().reads, 2);
    sqlx::query("UPDATE connections SET tracker_retry_at=NULL WHERE id=$1")
        .bind(f.run.connection)
        .execute(&pool)
        .await
        .unwrap();
    // A task attached by permanent ID has not yet had its first poll.
    sqlx::query(
        "INSERT INTO tracker_links(task_id,connection_id,external_item) VALUES ($1,$2,'671')",
    )
    .bind(f.run.task)
    .bind(f.run.connection)
    .execute(&pool)
    .await
    .unwrap();
    f.send(&confirm, StatusCode::CONFLICT).await;
    assert_eq!(f.site.lock().unwrap().reads, 3);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn jira_rechecks_the_project_issue_version_and_live_authority(pool: sqlx::PgPool) {
    let f = setup(pool.clone()).await;
    // The picker uses only stored setup and grants, even for the canonical
    // production host. Restore the loopback URL before any provider read.
    let endpoint: String = sqlx::query_scalar("SELECT endpoint FROM connections WHERE id=$1")
        .bind(f.run.connection)
        .fetch_one(&pool)
        .await
        .unwrap();
    let point_to = |url: String| {
        sqlx::query("UPDATE connections SET endpoint=$2 WHERE id=$1")
            .bind(f.run.connection)
            .bind(url)
            .execute(&pool)
    };
    for url in [
        format!("http://api.atlassian.com/ex/jira/{SITE}"),
        format!("https://api.atlassian.com.example.org/ex/jira/{SITE}"),
        format!("https://api.atlassian.com/ex/jira/{SITE}/other"),
        format!("https://api.atlassian.com/ex/jira/{SITE}?query=other"),
        "https://api.atlassian.com/ex/jira/replaced".to_owned(),
    ] {
        point_to(url).await.unwrap();
        assert_eq!(f.choices().await, json!([]));
    }
    point_to(format!("https://api.atlassian.com/ex/jira/{SITE}"))
        .await
        .unwrap();
    assert_eq!(
        f.choices().await,
        json!([{"connection":f.run.connection,"label":"jira.cloud","jira_cloud_id":SITE,"project":"OPS","number":KEY}])
    );
    assert_eq!(f.site.lock().unwrap().reads, 0);
    point_to(endpoint).await.unwrap();
    let confirm = preview(&f).await;
    let original = f.site.lock().unwrap().item.clone().unwrap();
    for (path, value) in [
        ("/key", json!("OPS-8")),
        ("/id", json!("680")),
        ("/fields/project/id", json!("10004")),
        ("/fields/project/key", json!("DEV")),
        ("/fields/status/id", json!("333")),
        ("/fields/status/statusCategory/key", json!("done")),
        ("/fields/resolution", json!({"id":"7"})),
        ("/fields/updated", json!("2026-11-05T09:00:02Z")),
        ("/fields/summary", json!("Changed")),
        ("/fields/assignee/active", json!(false)),
        ("/fields/assignee/accountType", json!("app")),
        ("/fields/assignee/accountId", json!(OTHER)),
        ("/fields/assignee", Value::Null),
    ] {
        let mut changed = original.clone();
        *changed.pointer_mut(path).unwrap() = value;
        f.site.lock().unwrap().item = Some(changed);
        f.send(&confirm, StatusCode::CONFLICT).await;
    }
    f.site.lock().unwrap().item = Some(original);
    f.site.lock().unwrap().problem = "partial";
    f.send(&confirm, StatusCode::CONFLICT).await;
    f.site.lock().unwrap().problem = "revoke-reviewer";
    f.send(&confirm, StatusCode::FORBIDDEN).await;
    let reads = f.site.lock().unwrap().reads;
    f.send(&confirm, StatusCode::FORBIDDEN).await;
    assert_eq!(f.site.lock().unwrap().reads, reads);
    f.run
        .store
        .add_membership(&f.run.admin, f.person, f.team, "reviewer")
        .await
        .unwrap();
    f.site.lock().unwrap().problem = "revoke-grant";
    f.send(&confirm, StatusCode::FORBIDDEN).await;
    assert_eq!(f.choices().await, json!([]));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks WHERE requester_id=$1")
            .bind(f.person)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn jira_preserves_receipt_across_restart_and_fences_pre_restore_reads(pool: sqlx::PgPool) {
    let f = setup(pool.clone()).await;
    let pending = preview(&f).await;
    let decision = preview(&f).await;
    recovery(pool, f, pending, decision, USER, OTHER).await;
}

pub(super) async fn recovery(
    pool: sqlx::PgPool,
    mut f: Fixture,
    pending: Value,
    decision: Value,
    owner: &str,
    next: &str,
) {
    let dc = owner.starts_with("jira-key:");
    let (first, second) = tokio::join!(
        f.send(&decision, StatusCode::OK),
        f.send(&decision, StatusCode::OK)
    );
    assert_eq!(first, second);
    let task: Uuid = serde_json::from_value(first["task_id"].clone()).unwrap();
    f.server.abort();
    (f.url, f.server) = server(&f.run).await;
    let reads = f.site.lock().unwrap().reads;
    assert!(
        f.site.lock().unwrap().recent[..reads]
            .iter()
            .all(|q| q.starts_with("fields=project%2Csummary"))
    );
    assert_eq!(f.send(&decision, StatusCode::OK).await, first);
    assert_eq!(f.site.lock().unwrap().reads, reads);
    assert_eq!(f.choices().await, json!([]));
    let input: Value = sqlx::query_scalar("SELECT input FROM tasks WHERE requester_id=$1")
        .bind(f.person)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        input,
        json!({"request":"Review the assigned issue.","tracker":{"connection":f.run.connection,"number":KEY}})
    );
    let store = &f.run.store;
    assert!(store.claim_live().await.unwrap().is_none());
    let old = store.claim_tracker(task).await.unwrap().unwrap();
    crate::backup::pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    let recovery = store.recovery_session(f.run.admin.id()).await.unwrap();
    let admin = store.authenticate(&recovery).await.unwrap();
    f.token = store.employee_session(&admin, f.person).await.unwrap();
    store.pause_seat(&admin, f.seat, false).await.unwrap();
    f.send(&pending, StatusCode::CONFLICT).await;
    assert_eq!(f.send(&decision, StatusCode::OK).await, first);
    assert_eq!(f.site.lock().unwrap().reads, reads);
    assert!(
        store
            .observe_tracker(old, "671", Some(owner.to_owned()))
            .await
            .is_err()
    );
    assert!(store.claim_live().await.unwrap().is_none());
    let due = || {
        sqlx::query("UPDATE tracker_links SET next_sync_at=clock_timestamp() WHERE task_id=$1")
            .bind(task)
            .execute(&pool)
    };
    let poll = || {
        f.run
            .runtime
            .poll_trackers(store, Some(Arc::new(f.run.key.clone())))
    };
    due().await.unwrap();
    poll().await.unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), task);
    let commitment = store
        .create_commitment(
            &admin,
            task,
            "Confirm the shipping date",
            chrono::Utc::now() + chrono::Duration::hours(1),
        )
        .await
        .unwrap();
    let successor = f.successor(&admin, next).await;
    let assign = |actor: &str| {
        // Keep the old login on Data Center: it cannot decide ownership.
        let field = if dc { "key" } else { "accountId" };
        f.site.lock().unwrap().item.as_mut().unwrap()["fields"]["assignee"][field] =
            json!(actor.strip_prefix("jira-key:").unwrap_or(actor))
    };
    assign(next);
    due().await.unwrap();
    poll().await.unwrap();
    assert!(store.pending_proposal(&lease).await.is_err());
    assert_eq!(
        store.detail(&admin, task).await.unwrap().task.seat_id,
        successor
    );
    assign("unmapped");
    due().await.unwrap();
    poll().await.unwrap();
    let held = store.detail(&admin, task).await.unwrap().task;
    assert_eq!(held.state, "waiting");
    assert!(store.claim_live().await.unwrap().is_none());
    due().await.unwrap();
    poll().await.unwrap();
    assert_eq!(
        store.detail(&admin, task).await.unwrap().task.revision,
        held.revision
    );
    let promises = store.commitments(&admin).await.unwrap();
    let projection = if dc {
        "fields=project%2Cassignee"
    } else {
        "fields=assignee"
    };
    assert!(
        f.site.lock().unwrap().recent[reads..]
            .iter()
            .all(|q| q == projection)
    );
    assert_eq!(
        (promises[0].id, promises[0].seat_id),
        (commitment.id, f.seat)
    );
}
