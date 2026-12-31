use super::*;
use openemployee_domain::swarm::SwarmPlan;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn discovery_and_every_read_recheck_identity_and_never_return_executor_material(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let token = fixture.admin_token;
    let admin = store.authenticate(&token).await.unwrap();
    let other = store.add_employee(&admin, "Outside").await.unwrap();
    let unrelated = store.employee_session(&admin, other.id).await.unwrap();
    let task = store
        .submit(
            &admin,
            fixture.seats[0],
            "Private task",
            json!({"request":"never-export-me"}),
            "mcp-case",
        )
        .await
        .unwrap();
    let mut plan: SwarmPlan = serde_json::from_str(include_str!(
        "../../../../../fixtures/swarms/security-review.json"
    ))
    .unwrap();
    plan.parent_seat = task.seat_id;
    plan.task_id = Some(task.id);
    plan.nodes.truncate(1);
    plan.nodes[0].seat_id = None;
    plan.nodes[0].role = None;
    plan.nodes[0].capabilities = vec![];
    let plan = store.create_swarm_plan(&admin, plan).await.unwrap();
    let run = store.start_swarm_run(&admin, plan.id).await.unwrap();
    store
        .set_swarm_status(
            &admin,
            run.id,
            openemployee_domain::swarm::SwarmStatus::Running,
        )
        .await
        .unwrap();
    let child = store
        .spawn_swarm_child(&admin, run.id, "security", None, "")
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = crate::api::router(store, None, crate::artifacts::Artifacts(None));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    let call = |session: &str, method: &str, params: Value| {
        client
            .post(&url)
            .bearer_auth(session)
            .json(&json!({"jsonrpc":"2.0","id":8,"method":method,"params":params}))
            .send()
    };
    assert_eq!(
        call("invalid", "tools/list", json!({}))
            .await
            .unwrap()
            .status(),
        401
    );
    let init: Value = call(&token, "initialize", json!({"protocolVersion":PROTOCOL}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(init["result"]["protocolVersion"], PROTOCOL);
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(&token)
            .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .send()
            .await
            .unwrap()
            .status(),
        202
    );
    let list: Value = call(&token, "tools/list", json!({}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    for tool in list["result"]["tools"].as_array().unwrap() {
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        let name = tool["name"].as_str().unwrap();
        let args = if name.contains("swarm") {
            json!({"run_id":run.id})
        } else {
            json!({"task_id":task.id})
        };
        let query = json!({"name":name,"arguments":args});
        let denied: Value = call(&unrelated, "tools/call", query.clone())
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(denied["result"]["isError"], true);
        let ok = call(&token, "tools/call", query).await.unwrap();
        assert_eq!(ok.headers()["cache-control"], "private, no-store");
        let result: Value = ok.json().await.unwrap();
        assert_eq!(result["result"]["isError"], false);
        let body = result.to_string();
        for secret in [
            "never-export-me",
            "lease_token",
            "Private task",
            &child.lease_token.to_string(),
        ] {
            assert!(!body.contains(secret));
        }
    }
    let denied: Value = call(
        &token,
        "tools/call",
        json!({"name":"openemployee.swarm.approve"}),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(denied["error"]["code"], -32602);
    // A store failure after authentication is a tool failure. It must not
    // leak database diagnostics or break the JSON-RPC session.
    sqlx::query("ALTER TABLE swarm_evidence RENAME TO test_unavailable_evidence")
        .execute(&pool)
        .await
        .unwrap();
    let failed = call(
        &token,
        "tools/call",
        json!({"name":"openemployee.swarm.snapshot","arguments":{"run_id":run.id}}),
    )
    .await
    .unwrap();
    assert_eq!(failed.status(), 200);
    let body: Value = failed.json().await.unwrap();
    assert_eq!(body["result"]["isError"], true);
    assert!(!body.to_string().contains("swarm_evidence"));
    assert!(!body.to_string().contains("lease_token"));
    sqlx::query("UPDATE sessions SET revoked_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        call(&token, "tools/list", json!({}))
            .await
            .unwrap()
            .status(),
        401
    );
    server.abort();
}
