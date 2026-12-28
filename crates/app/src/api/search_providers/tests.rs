use super::*;
use openemployee_store::Keyring;
use std::{io::Write, os::unix::fs::OpenOptionsExt, sync::Arc};

const KEY: &str = "synthetic-search-subscription";

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable PostgreSQL cluster"]
async fn web_search_is_reviewed_locally_and_recovers_without_replacing_grants(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Search", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&admin, "Dispatch").await.unwrap().id;
    let person = store.add_employee(&admin, "Owner").await.unwrap().id;
    store
        .add_membership(&admin, person, team, "owner")
        .await
        .unwrap();
    let other = store.employee_session(&admin, person).await.unwrap();
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .mode(0o600)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    let app = router(
        store.clone(),
        Some(Arc::new(key)),
        crate::artifacts::Artifacts(None),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = format!("{root}/connections/search");
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = |suffix: &str, body: &Value| {
        http.post(format!("{url}{suffix}"))
            .bearer_auth(&token)
            .json(body)
    };
    assert_eq!(
        http.get(&url)
            .bearer_auth(&other)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let id = Uuid::new_v4();
    let mut plan = json!({"id":id,"label":"Public research","team_id":team,"search":{"provider":"brave_search"}});
    for search in [
        json!({"provider":"brave_search","endpoint":"https://other.invalid/secret"}),
        json!({"provider":"searxng","endpoint":"https://other.invalid/?key=secret"}),
        json!({"provider":"searxng","endpoint":"http://other.invalid/secret"}),
        json!({"provider":"searxng","endpoint":"https://other.invalid/","credential":KEY}),
        json!({"provider":"other.invalid"}),
    ] {
        let mut invalid = plan.clone();
        invalid["search"] = search;
        let response = post("/preview", &invalid).send().await.unwrap();
        assert!(response.status().is_client_error());
        let body = response.text().await.unwrap();
        assert!(!body.contains("secret") && !body.contains(KEY) && !body.contains("other.invalid"));
    }
    let review: Value = post("/preview", &plan)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(review["review"]["endpoint"], "https://api.search.brave.com");
    assert_eq!(review["review"]["require_review"], true);
    assert_eq!(review["review"]["team_needs_id"], false);
    // The reviewer saw only a name. A new namesake requires an explicit team ID.
    store.add_team(&admin, "Dispatch").await.unwrap();
    let previous = json!({"plan":plan,"digest":review["digest"],"credential":KEY});
    assert_eq!(
        post("", &previous).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let review: Value = post("/preview", &plan)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(review["review"]["team_needs_id"], true);
    assert_eq!(review["review"]["plan"]["team_id"], json!(team));
    let body = json!({"plan":plan,"digest":review["digest"],"credential":KEY});
    assert_eq!(
        http.post(&url)
            .bearer_auth(&other)
            .json(&body)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let mut stale = body.clone();
    stale["plan"]["label"] = json!("changed");
    assert_eq!(
        post("", &stale).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let (first, second) = tokio::join!(post("", &body).send(), post("", &body).send());
    let first: Value = first
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let second: Value = second
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(first["id"], json!(id));
    let mut replace = body.clone();
    replace["credential"] = json!("different");
    assert_eq!(
        post("", &replace).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let read = || {
        http.get(format!("{url}?connection_id={id}"))
            .bearer_auth(&token)
    };
    let row: Value = read()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(row["digest"], review["digest"]);
    assert_eq!(row["workers"], 0);
    assert_eq!(row["bindings"], 1);
    assert_eq!(row["team_needs_id"], true);
    assert_eq!(row["origin"], "https://api.search.brave.com");
    assert!(!row.to_string().contains(KEY));
    plan["id"] = json!(Uuid::new_v4());
    plan["search"] =
        json!({"provider":"searxng","endpoint":"https://search.example.org/private-path"});
    let review: Value = post("/preview", &plan)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut self_hosted = json!({"plan":plan,"digest":review["digest"],"credential":KEY});
    assert_eq!(
        post("", &self_hosted).send().await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    self_hosted.as_object_mut().unwrap().remove("credential");
    post("", &self_hosted)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let catalog = http
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(catalog.headers()["cache-control"], "private, no-store");
    let catalog: Value = catalog.json().await.unwrap();
    assert_eq!(catalog["items"].as_array().unwrap().len(), 2);
    assert!(!catalog.to_string().contains("private-path") && !catalog.to_string().contains(KEY));
    let available = store.seat_setup_options(&admin, Some(team)).await.unwrap();
    let options = available["bindings"].as_array().unwrap();
    assert_eq!(options.len(), 2);
    assert!(
        options
            .iter()
            .all(|g| g["require_review"] == true && g["resource"] == "public")
    );
    store
        .revoke(&admin, openemployee_store::Revocable::Connection, id)
        .await
        .unwrap();
    assert_eq!(
        post("", &body).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let revoked: Value = read()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(revoked["enabled"], false);
    assert_eq!(revoked["configured"], false);
    server.abort();
}
