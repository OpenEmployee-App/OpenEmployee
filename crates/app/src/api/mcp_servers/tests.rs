use super::*;
use crate::artifacts::Artifacts;
use openemployee_domain::presets::Preset;
use openemployee_store::{Keyring, NewConnection, Revocable};
use sqlx::PgPool;
use std::{io::Write, os::unix::fs::OpenOptionsExt};

fn operation(capability: &str, name: &str, verification: Value) -> Value {
    json!({
        "capability":capability, "method":"post",
        "path":[{"kind":"literal","text":"private-template"}], "resource_depth":2,
        "arguments":{"state":{"kind":"text","required":true,"allowed":["private-value"]}},
        "mcp":{"name":name,"protocol_version":"2025-11-25","resource_argument":"case"},
        "verification":verification
    })
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn admins_recover_only_the_selected_mcp_metadata_and_scoped_approvals(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let key = store.bootstrap("Fixture", "Admin").await.unwrap();
    let who = store.authenticate(&key).await.unwrap();
    let team = store.add_team(&who, "Operations").await.unwrap().id;
    let owner = store.add_employee(&who, "Team lead").await.unwrap();
    store
        .add_membership(&who, owner.id, team, "owner")
        .await
        .unwrap();
    let owner_key = store.employee_session(&who, owner.id).await.unwrap();
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let encryption = Keyring::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();

    let setup = |team_id: Option<Uuid>| {
        serde_json::from_value(json!({
        "provider":"mcp","team_id":team_id,"label":"Case service",
        "endpoint":"https://cases.example.test:9443/private-endpoint",
        "credential":"private-credential",
        "operations":[
            operation("cases.update","update_case",json!({"kind":"response_match",
                "receipt":"/result/private-receipt","pointer":"/result/private-result","argument":"state"})),
            operation("cases.open","open_case",json!({"kind":"receipt","pointer":"/result/private-id"}))
        ]
    })).unwrap()
    };
    let selected = store
        .register_connection(&who, setup(Some(team)), Some(&encryption))
        .await
        .unwrap()
        .id;
    let other = store
        .register_connection(&who, setup(None), Some(&encryption))
        .await
        .unwrap()
        .id;
    let unrelated = store
        .register_connection(
            &who,
            NewConnection {
                provider: Preset::Linear.provider().into(),
                team_id: None,
                label: "private-unrelated".into(),
                endpoint: "https://unrelated.example.test".into(),
                credential: None,
                operations: Preset::Linear.operations(),
            },
            None,
        )
        .await
        .unwrap()
        .id;
    let grant = |connection: Uuid, resource: &str, expired: bool| {
        let mut value = json!({"connection":connection,"capability":"cases.update","resource":resource,
            "require_review":true,"include_children":!expired});
        if expired {
            value["expires_at"] = json!("2001-01-01T00:00:00Z");
        } else {
            value["arguments"] = json!({"state":["private-value"]});
        }
        serde_json::from_value(value).unwrap()
    };
    let current = store
        .allow_binding(&who, team, grant(selected, "cases", false))
        .await
        .unwrap();
    let expired = store
        .allow_binding(&who, team, grant(selected, "cases/123", true))
        .await
        .unwrap();
    let foreign = store
        .allow_binding(&who, team, grant(other, "private-scope", false))
        .await
        .unwrap();

    // Readback must work without the credential key, even after a lost reply.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!(
        "http://{}/api/v1/connections/mcp",
        listener.local_addr().unwrap()
    );
    let app = router(store.clone(), None, Artifacts(None));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let read =
        |query: &str, actor: &str| http.get(format!("{root}{query}")).bearer_auth(actor).send();
    let detail = format!("?connection_id={selected}");
    assert_eq!(
        http.get(&root).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    for (query, user, want) in [
        ("", &owner_key, StatusCode::FORBIDDEN),
        (detail.as_str(), &owner_key, StatusCode::FORBIDDEN),
        ("?limit=0", &key, StatusCode::UNPROCESSABLE_ENTITY),
        ("?limit=101", &key, StatusCode::UNPROCESSABLE_ENTITY),
        ("?after=private-cursor", &key, StatusCode::BAD_REQUEST),
        (&format!("?after={unrelated}"), &key, StatusCode::NOT_FOUND),
        (
            &format!("?connection_id={unrelated}"),
            &key,
            StatusCode::NOT_FOUND,
        ),
        (
            &format!("{detail}&after={foreign}"),
            &key,
            StatusCode::NOT_FOUND,
        ),
    ] {
        let result = read(query, user).await.unwrap();
        assert_eq!(result.status(), want);
        assert_eq!(result.headers()[header::CACHE_CONTROL], "private, no-store");
        assert!(!result.text().await.unwrap().contains("private-"));
    }
    let page = |query: String| {
        let request = read(&query, &key);
        async move {
            let result = request.await.unwrap().error_for_status().unwrap();
            assert_eq!(result.headers()[header::CACHE_CONTROL], "private, no-store");
            let text = result.text().await.unwrap();
            assert!(!text.contains("private-"));
            serde_json::from_str::<Value>(&text).unwrap()
        }
    };
    let first = page("?limit=1".into()).await;
    let next = first["next_after"].as_str().unwrap();
    assert_eq!(first["items"][0]["id"], next);
    let second = page(format!("?limit=1&after={next}")).await;
    assert!(second["next_after"].is_null());
    let mut servers = [first["items"][0].clone(), second["items"][0].clone()];
    servers.sort_by_key(|s| s["team_id"].is_string());
    assert_eq!(servers[0]["id"], json!(other));
    assert!(servers[0]["team_id"].is_null() && servers[0]["team_label"].is_null());
    assert_eq!(
        servers[1],
        json!({"id":selected,"label":"Case service","origin":"https://cases.example.test:9443",
        "team_id":team,"team_label":"Operations","enabled":true,"tool_count":2})
    );
    let first = page(format!("{detail}&limit=1")).await;
    assert_eq!(first["server"], servers[1]);
    assert_eq!(first["tools"][0]["verification"], "receipt");
    assert!(first["tools"][0]["match_argument"].is_null());
    assert_eq!(
        first["tools"][1],
        json!({"capability":"cases.update","name":"update_case",
        "protocol_version":"2025-11-25","resource_argument":"case","resource_depth":2,
        "verification":"response_match","match_argument":"state",
        "arguments":[{"name":"state","kind":"text","required":true,"allowed_count":1}]})
    );
    let next = first["next_after"].as_str().unwrap();
    assert_eq!(first["items"][0]["id"], next);
    let second = page(format!("{detail}&after={next}&limit=1")).await;
    assert!(second["next_after"].is_null());
    let mut approvals = [first["items"][0].clone(), second["items"][0].clone()];
    approvals.sort_by_key(|b| b["active"].as_bool().unwrap());
    assert_eq!(approvals[0]["id"], json!(expired));
    assert_eq!(approvals[0]["active"], false);
    assert_eq!(approvals[0]["restricted_arguments"], json!([]));
    assert_eq!(
        approvals[1],
        json!({"id":current,"team_id":team,"team_label":"Operations","capability":"cases.update",
        "resource":"cases","include_children":true,"require_review":true,
        "enabled":true,"active":true,"expires_at":null,"restricted_arguments":["state"]})
    );
    store
        .revoke(&who, Revocable::Binding, current)
        .await
        .unwrap();
    let revoked = page(detail).await;
    assert!(
        revoked["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["active"] == false)
    );
    store
        .revoke(&who, Revocable::Connection, other)
        .await
        .unwrap();
    // A malformed legacy URL must never fall back to the supplied text.
    sqlx::query("UPDATE connections SET endpoint=$2 WHERE id=$1")
        .bind(other)
        .bind("https://private-user:private-token@example.test/private-path?private-query")
        .execute(&pool)
        .await
        .unwrap();
    let disabled = read(&format!("?connection_id={other}"), &key)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(disabled["server"]["enabled"], false);
    assert!(disabled["server"]["origin"].is_null());
    assert!(!disabled["server"].to_string().contains("private-"));
    assert_eq!(disabled["items"][0]["active"], false);
    assert_eq!(disabled["items"][0]["enabled"], true);

    let inspected: Vec<(Uuid, Value)> =
        sqlx::query_as("SELECT actor_id,detail FROM history WHERE event='admin.mcp_inspected'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(inspected.len(), 6);
    for (actor, record) in inspected {
        assert_eq!(actor, who.id());
        assert!(
            record == json!({"connection_id":null})
                || record == json!({"connection_id":selected})
                || record == json!({"connection_id":other})
        );
    }
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn mcp_readback_waiting_for_the_journal_rechecks_the_admin_session(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let key = store.bootstrap("Fixture", "Admin").await.unwrap();
    let admin = store.authenticate(&key).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/v1/connections/mcp",
        listener.local_addr().unwrap()
    );
    let app = router(store, None, Artifacts(None));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE history IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET expires_at=clock_timestamp()+interval '2 seconds' WHERE principal_id=$1")
        .bind(admin.id()).execute(&pool).await.unwrap();
    let release = async {
        tokio::time::timeout(std::time::Duration::from_secs(8),async {
            loop {
                let ready:bool=sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database()
                        AND $1=ANY(pg_blocking_pids(pid)))
                     AND EXISTS(SELECT FROM sessions WHERE principal_id=$2 AND expires_at<=clock_timestamp())"
                ).bind(pid).bind(admin.id()).fetch_one(&pool).await.unwrap();
                if ready {break;}
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        }).await.unwrap();
        blocker.commit().await.unwrap();
    };
    let (result, ()) = tokio::join!(http.get(url).bearer_auth(key).send(), release);
    let result = result.unwrap();
    assert_eq!(result.status(), StatusCode::FORBIDDEN);
    assert_eq!(result.headers()[header::CACHE_CONTROL], "private, no-store");
    assert!(result.json::<Value>().await.unwrap().get("items").is_none());
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM history WHERE event='admin.mcp_inspected'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 0);
    server.abort();
}
