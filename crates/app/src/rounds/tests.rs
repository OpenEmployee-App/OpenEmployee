use super::*;
use chrono::{Duration, Utc};
use serde_json::json;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn schedule_http_pins_review_and_controls_without_issuing_work_on_read(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seed = store.seed_fixture().await.unwrap();
    let auth = &seed.admin_token;
    let admin = store.authenticate(auth).await.unwrap();
    let manager = seed.seats[0];
    let report = store.fixture_standby(&admin, manager).await.unwrap();
    let task = store
        .submit(
            &admin,
            manager,
            "Seed",
            json!({"private":"Sensitive seed"}),
            "seed",
        )
        .await
        .unwrap();
    let visitor = store.add_employee(&admin, "Visitor").await.unwrap().id;
    let guest = store.employee_session(&admin, visitor).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(store))
            .await
            .unwrap()
    });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{base}/tasks/{}/round-schedules", task.id);
    let start = Utc::now() + Duration::days(2);
    let request = json!({"revision":task.revision,"project":"renewal","work_item":"weekly","duty":"match",
        "zone":"UTC","cadence":"weekly","count":6,"start_at":start,
        "check_at":start+Duration::hours(1),"due_at":start+Duration::hours(2),"outcome":"Account review",
        "reports":[{"seat_id":report,"question":"Check review status","evidence":"Review date"}]});
    let create = |token: &str, body: &Value| {
        client
            .post(&url)
            .bearer_auth(token)
            .header("Idempotency-Key", "schedule")
            .json(body)
            .send()
    };
    assert_eq!(
        create(&guest, &request).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let mut excessive = request.clone();
    excessive["count"] = json!(53);
    assert_eq!(
        create(auth, &excessive).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let created = create(auth, &request).await.unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    assert_eq!(
        created.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let saved: Value = created.json().await.unwrap();
    assert_eq!(saved["expected"], 1);
    assert_eq!(saved["count"], 6);
    assert_eq!(saved["can_pause"], true);
    assert_eq!(
        create(auth, &request).await.unwrap().status(),
        StatusCode::OK
    );
    let list = format!("{base}/round-schedules");
    let detail = format!("{list}/{}", saved["id"].as_str().unwrap());
    let get = |path: &str, token: &str| client.get(path).bearer_auth(token).send();
    let items = get(&list, auth)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(items["items"], json!([saved]));
    assert_eq!(
        get(&list, &guest)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["items"],
        json!([])
    );
    assert_eq!(
        get(&detail, &guest).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let view = get(&detail, auth)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(view["occurrences"].as_array().unwrap().len(), 6);
    assert!(!view.to_string().contains("Sensitive seed"));
    let change = |action: &str, revision: i64, token: &str| {
        client
            .post(format!("{detail}/{action}"))
            .bearer_auth(token)
            .json(&json!({"revision":revision}))
            .send()
    };
    assert_eq!(
        change("pause", 1, &guest).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let paused = change("pause", 1, auth)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(paused["can_resume"], true);
    assert_eq!(
        change("resume", 1, auth).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        change("resume", 2, auth).await.unwrap().status(),
        StatusCode::OK
    );
    let revoked = change("revoke", 3, auth)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(revoked["state"], "revoked");
    assert!(revoked["next_at"].is_null());
    let view = get(&detail, auth)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(
        view["occurrences"]
            .as_array()
            .unwrap()
            .iter()
            .all(|o| o["state"] == "canceled")
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn round_endpoints_pin_the_requested_roster_and_avoid_privileged_disclosure(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let token = &fixture.admin_token;
    let admin = store.authenticate(token).await.unwrap();
    let [manager, report, outsider] = fixture.seats[..] else {
        panic!("expected three seats")
    };
    sqlx::query("UPDATE seats SET team_id=(SELECT team_id FROM seats WHERE id=$1) WHERE id=$2")
        .bind(manager)
        .bind(report)
        .execute(&pool)
        .await
        .unwrap();
    let visitor = store.add_employee(&admin, "Visitor").await.unwrap();
    let guest = store.employee_session(&admin, visitor.id).await.unwrap();
    let task = store
        .submit(
            &admin,
            manager,
            "Check renewals",
            json!({"note":"Private ledger"}),
            "friday",
        )
        .await
        .unwrap();
    let app = routes().with_state(store.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let options = format!("{base}/tasks/{}/round-options", task.id);
    let open = format!("{base}/tasks/{}/rounds", task.id);
    let config = client
        .get(&options)
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(config.headers()[header::CACHE_CONTROL], "private, no-store");
    let data: Value = config.json().await.unwrap();
    assert_eq!(data["seats"].as_array().unwrap().len(), 1);
    assert_eq!(data["seats"][0]["id"], json!(report));
    assert!(!data.to_string().contains(&outsider.to_string()));
    let mut request = json!({"revision":task.revision,"project":"acme","duty":data["duties"][0]["id"],
        "period":"2026-W50","work_item":"renewal","zone":"America/New_York","outcome":"Resolve the renewal",
        "check_at":Utc::now()+Duration::hours(1),"due_at":Utc::now()+Duration::hours(2),
        "reports":[{"seat_id":report,"question":"Review timing","evidence":"Contract version"}]});
    let create = |payload: &Value| {
        client
            .post(&open)
            .bearer_auth(token)
            .header("Idempotency-Key", "first")
            .json(payload)
            .send()
    };
    assert_eq!(
        client
            .post(&open)
            .bearer_auth(token)
            .json(&request)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let first = create(&request).await.unwrap();
    assert_eq!(first.status(), StatusCode::CREATED);
    let round: Value = first.json().await.unwrap();
    let detail = format!("{base}/rounds/{}", round["id"].as_str().unwrap());
    assert_eq!(create(&request).await.unwrap().status(), StatusCode::OK);
    let mut other_period = request.clone();
    other_period["period"] = json!("2026-W51");
    assert_eq!(
        create(&other_period).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    request["outcome"] = json!("Use new terms");
    assert_eq!(
        create(&request).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    for path in [&options, &detail] {
        let denied = client.get(path).bearer_auth(&guest).send().await.unwrap();
        assert_eq!(denied.status(), StatusCode::NOT_FOUND);
        assert_eq!(denied.headers()[header::CACHE_CONTROL], "private, no-store");
    }
    let list = format!("{base}/rounds");
    assert_eq!(
        client.get(&list).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    for _ in 0..2 {
        let page: Value = client
            .get(&list)
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(page["items"], json!([round]));
        assert!(!page.to_string().contains("Private ledger"));
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM leases")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks")
            .fetch_one(&pool)
            .await
            .unwrap(),
        2
    );
    server.abort();
}
