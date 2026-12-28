use super::*;

const ACTOR: &str = "jira-key:JIRAUSER103";
const SECOND: &str = "jira-key:JIRAUSER104";
const NAME: &str = "local-colleague";

async fn read(
    State((site, pool)): State<(Shared, sqlx::PgPool)>,
    headers: HeaderMap,
    uri: OriginalUri,
) -> Response {
    authenticated_call(&headers);
    assert_eq!(headers["cache-control"], "no-cache");
    let fields = uri.query().unwrap();
    assert!(matches!(
        fields,
        "fields=project%2Cassignee"
            | "fields=project%2Csummary%2Cupdated%2Cassignee%2Cstatus%2Cresolution"
    ));
    let (problem, mut item) = {
        let mut s = site.lock().unwrap();
        s.reads += 1;
        s.recent.push(fields.to_owned());
        (s.problem, s.item.clone().unwrap())
    };
    let base = if problem == "different-site" {
        "other.invalid"
    } else {
        headers["host"].to_str().unwrap()
    };
    item["self"] = json!(format!(
        "http://{base}/jira/rest/api/2/issue/{}",
        item["id"].as_str().unwrap()
    ));
    if problem == "withdraw" {
        sqlx::query("DELETE FROM request_allowlist")
            .execute(&pool)
            .await
            .unwrap();
    }
    if problem == "withdraw-reader" {
        sqlx::query(
            "UPDATE grants SET revoked_at=clock_timestamp() WHERE grant_spec->>'resource'='OPS-7'",
        )
        .execute(&pool)
        .await
        .unwrap();
    }
    if fields == "fields=project%2Cassignee" {
        item["fields"]
            .as_object_mut()
            .unwrap()
            .retain(|k, _| matches!(k.as_str(), "project" | "assignee"));
    }
    Json(item).into_response()
}

async fn fixture(pool: sqlx::PgPool) -> Fixture {
    let site = Shared::default();
    site.lock().unwrap().item = Some(json!({"id":"671","key":"OPS-7","fields":{
        "project":{"key":"OPS","id":"101"},"status":{"id":"3","statusCategory":{"key":"indeterminate"}},
        "summary":"Private Jira question","updated":"2026-11-05T12:00:00.000+0200","resolution":null,
        "assignee":{"active":true,"key":"JIRAUSER103","name":NAME,"displayName":"Private personal name"}
    }}));
    let router = Router::new()
        .route("/jira/rest/api/2/issue/OPS-7", get(read))
        .with_state((site.clone(), pool.clone()));
    jira::prepare(pool, site, router, Preset::JiraDataCenter, "/jira", ACTOR).await
}

async fn review(f: &Fixture) -> Value {
    let response = f.send(&f.draft(), StatusCode::OK).await;
    assert_eq!(response["status"], "review");
    assert_eq!(response["assignee"], ACTOR);
    assert_eq!(response["issue_id"], "671");
    assert!(
        response["jira_dc_site"]
            .as_str()
            .unwrap()
            .ends_with("/jira")
    );
    assert!(response.get("jira_cloud_id").is_none() && !response.to_string().contains(NAME));
    json!({"action":"confirm","review":response["review"],"digest":response["digest"]})
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn dc_restored_assignment_follows_keys_even_if_the_same_login_is_reused(pool: sqlx::PgPool) {
    let f = fixture(pool.clone()).await;
    let pending = review(&f).await;
    let decision = review(&f).await;
    jira::recovery(pool, f, pending, decision, ACTOR, SECOND).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn dc_poll_losing_read_access_fences_the_previous_success(pool: sqlx::PgPool) {
    let f = fixture(pool.clone()).await;
    let decision = review(&f).await;
    let receipt = f.send(&decision, StatusCode::OK).await;
    let task: Uuid = serde_json::from_value(receipt["task_id"].clone()).unwrap();
    let store = &f.run.store;
    let poll = || {
        f.run
            .runtime
            .poll_trackers(store, Some(Arc::new(f.run.key.clone())))
    };
    poll().await.unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    f.site.lock().unwrap().problem = "withdraw-reader";
    sqlx::query("UPDATE tracker_links SET next_sync_at=now() WHERE task_id=$1")
        .bind(task)
        .execute(&pool)
        .await
        .unwrap();
    poll().await.unwrap();
    let status = store
        .tracker_health(&f.run.admin, task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.last_failure.as_deref(), Some("unauthorized"));
    assert!(!status.fresh);
    assert!(store.pending_proposal(&lease).await.is_err());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn dc_import_never_accepts_a_login_or_cloud_user_as_a_directory_key(pool: sqlx::PgPool) {
    let f = fixture(pool.clone()).await;
    let site = f.choices().await;
    assert_eq!(site.as_array().unwrap().len(), 1);
    assert_eq!(site[0]["number"], "OPS-7");
    assert!(site[0]["jira_dc_site"].as_str().unwrap().ends_with("/jira"));
    let saved = site[0]["jira_dc_site"].as_str().unwrap();
    let endpoint = |value: &str| {
        sqlx::query("UPDATE connections SET endpoint=$2 WHERE id=$1")
            .bind(f.run.connection)
            .bind(value.to_owned())
            .execute(&pool)
    };
    // Inspect local eligibility only. No external origin receives a GET.
    for invalid in [
        "https://work.atlassian.net",
        "https://api.atlassian.com",
        "https://jira.example.org/rest/api/2",
        "https://jira.example.org/jira?project=OPS",
    ] {
        endpoint(invalid).await.unwrap();
        assert_eq!(f.choices().await, json!([]));
    }
    for base in [
        "https://work.example.org",
        "https://work.example.org:8443/jira",
    ] {
        endpoint(base).await.unwrap();
        assert_eq!(f.choices().await[0]["jira_dc_site"], base);
    }
    endpoint(saved).await.unwrap();
    let configure = |actor: &str| {
        sqlx::query("UPDATE tracker_assignees SET external_actor=$2 WHERE connection_id=$1")
            .bind(f.run.connection)
            .bind(actor.to_owned())
            .execute(&pool)
    };
    for invalid in [NAME, "jira-key:.", "jira-key:..", "jira-key:bad:value"] {
        configure(invalid).await.unwrap();
        assert_eq!(f.choices().await, json!([]));
        f.send(&f.draft(), StatusCode::FORBIDDEN).await;
    }
    assert_eq!(f.site.lock().unwrap().reads, 0);
    configure(ACTOR).await.unwrap();
    let decision = review(&f).await;
    let original = f.site.lock().unwrap().item.clone().unwrap();
    for (path, value) in [
        ("/id", json!("672")),
        ("/key", json!("OPS-8")),
        ("/fields/project/key", json!("DEV")),
        ("/fields/project/id", json!("103")),
        ("/fields/updated", json!("2026-11-05T12:00:01.000+0200")),
        ("/fields/status/statusCategory/key", json!("done")),
        ("/fields/summary", json!("Another summary")),
        ("/fields/assignee/key", json!("JIRAUSER104")),
        ("/fields/assignee/active", json!(false)),
        ("/fields/assignee/name", json!("renamed")),
        ("/fields/assignee", json!({"name":NAME,"active":true})),
        (
            "/fields/assignee",
            json!({"name":NAME,"key":"JIRAUSER103","active":true,"accountId":"cloud"}),
        ),
        ("/fields/assignee", Value::Null),
    ] {
        let mut next = original.clone();
        *next.pointer_mut(path).unwrap() = value;
        f.site.lock().unwrap().item = Some(next);
        f.send(&decision, StatusCode::CONFLICT).await;
    }
    f.site.lock().unwrap().item = Some(original);
    f.site.lock().unwrap().problem = "different-site";
    f.send(&decision, StatusCode::CONFLICT).await;
    f.site.lock().unwrap().problem = "withdraw";
    f.send(&decision, StatusCode::FORBIDDEN).await;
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
