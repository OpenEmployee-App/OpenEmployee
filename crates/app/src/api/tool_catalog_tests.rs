use super::*;
use crate::artifacts::Artifacts;
use openemployee_domain::presets::Preset;
use openemployee_store::{NewConnection, Revocable};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn seat_tools_require_management_and_never_search_raw_configuration(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&admin, "Product").await.unwrap().id;
    let owner = store.add_employee(&admin, "Team lead").await.unwrap().id;
    let manager = store.employee_session(&admin, owner).await.unwrap();
    store
        .add_membership(&admin, owner, team, "owner")
        .await
        .unwrap();
    let other = store.add_employee(&admin, "Reviewer").await.unwrap().id;
    let reviewer = store.employee_session(&admin, other).await.unwrap();
    store
        .add_membership(&admin, other, team, "reviewer")
        .await
        .unwrap();
    let model = store
        .register_model(
            &admin,
            serde_json::from_value(json!({
                "profile":{"label":"Private model","endpoint":"https://private.invalid/model",
                    "model":"local","data":{"scope":"all_authorized"},"max_call_micros":0}
            }))
            .unwrap(),
            None,
        )
        .await
        .unwrap()
        .id;
    let app = store
        .register_connection(
            &admin,
            NewConnection {
                team_id: Some(team),
                label: "Private workspace".into(),
                provider: Preset::Linear.provider().into(),
                endpoint: "https://private.invalid/provider".into(),
                credential: None,
                operations: Preset::Linear.operations(),
            },
            None,
        )
        .await
        .unwrap()
        .id;
    let mut bindings = Vec::new();
    for (capability, args) in [
        ("tracker.issue.read", json!({})),
        ("tracker.issue.rename", json!({"title":["Private value"]})),
    ] {
        let grant = serde_json::from_value(json!({
            "connection":app,"capability":capability,"resource":"PRIVATE-42","arguments":args
        }))
        .unwrap();
        bindings.push(store.allow_binding(&admin, team, grant).await.unwrap());
    }
    let mut role: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/operations.json")).unwrap();
    role.capabilities = vec![
        "tracker.issue.read".into(),
        "tracker.issue.rename".into(),
        "unbound.scan".into(),
    ];
    let digest = store.publish_role(&admin, role.clone()).await.unwrap();
    let seat = store
        .deploy(
            &admin,
            serde_json::from_value(json!({
                "name":"Project lead","team_id":team,"mode":"supervised","role":role.role,
                "digest":digest,"primary":model,"bindings":bindings,"company_requests":true
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/v1/seats/{seat}/tools",
        listener.local_addr().unwrap()
    );
    let routes = router(store.clone(), None, Artifacts(None));
    let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let read = |suffix: &str, user: &str| {
        client
            .get(format!("{url}{suffix}"))
            .bearer_auth(user)
            .send()
    };
    assert_eq!(
        client.get(&url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        read("", &reviewer).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        read("?unsupported=1", &manager).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let first = read("?limit=1", &token)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(first.headers()[header::CACHE_CONTROL], "private, no-store");
    let first: Value = first.json().await.unwrap();
    let cursor = first["next_after"].as_str().unwrap();
    assert_eq!(first["items"][0]["id"], cursor);
    let audit: Value = sqlx::query_scalar(
        "SELECT detail FROM history WHERE actor_id=$1 AND event='admin.seat_tools_inspected'",
    )
    .bind(admin.id())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audit, json!({"seat_id":seat,"bindings":[cursor]}));
    let last: Value = read(&format!("?after={cursor}&limit=1"), &manager)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(last["items"][0]["id"], cursor);
    assert!(last["next_after"].is_null());
    let all: Value = read("", &manager)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(all["items"], json!([first["items"][0], last["items"][0]]));
    for term in [
        "private",
        "PRIVATE-42",
        "unbound",
        "graphql",
        &app.to_string(),
    ] {
        assert!(
            !all.to_string()
                .to_lowercase()
                .contains(&term.to_lowercase())
        );
        let result: Value = read(&format!("?q={term}"), &manager)
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(result, json!({"items":[],"next_after":null}));
    }
    let rename: Value = read("?q=RENAME%20AN%20ISSUE", &manager)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        rename,
        json!({"items":[{
        "id":bindings[1],"title":"Rename an issue","capability":"tracker.issue.rename",
        "provider":"linear","effect":"write","review":"required","scope":"exact",
        "required_inputs":1,"optional_inputs":0,"expires_at":null
    }],"next_after":null})
    );
    store
        .revoke(&admin, Revocable::Binding, bindings[1])
        .await
        .unwrap();
    let remaining: Value = read("?limit=1", &manager)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(remaining["items"][0]["id"], json!(bindings[0]));
    assert_eq!(remaining["items"][0]["effect"], "read");
    assert!(remaining["next_after"].is_null());
    store
        .add_membership(&admin, owner, team, "member")
        .await
        .unwrap();
    assert_eq!(
        read(&format!("?after={cursor}"), &manager)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    server.abort();
}
