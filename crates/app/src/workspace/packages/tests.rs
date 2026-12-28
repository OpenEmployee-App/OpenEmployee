use super::*;
use axum::response::Redirect;
use openemployee_domain::sha256;
use serde_json::{Value, json};
use tokio::net::TcpListener;

const MODULE: &str = "def total(values):\n    return sum(values)\n";

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn registry_enforces_source_digest_seat_and_named_human(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(store.postgres())
        .await
        .unwrap();
    let owner = store.add_employee(&admin, "Team owner").await.unwrap();
    store
        .add_membership(&admin, owner.id, team, "owner")
        .await
        .unwrap();
    let reviewer = store
        .add_employee(&admin, "Library reviewer")
        .await
        .unwrap();
    let operator = store.employee_session(&admin, owner.id).await.unwrap();
    let delegate = store.employee_session(&admin, reviewer.id).await.unwrap();
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    let app = crate::api::router(store.clone(), None, crate::artifacts::Artifacts(None))
        .route("/repo/ledger/1/ledger.py", get(|| async { MODULE }))
        .route(
            "/repo/ledger/2/ledger.py",
            get(|| async { Redirect::temporary("/repo/ledger/1/ledger.py") }),
        )
        .route(
            "/repo/ledger/3/ledger.py",
            get(|| async { "x".repeat(PACKAGE_BYTES + 1) }),
        );
    let server = tokio::spawn(async move { axum::serve(server, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let root = format!("{base}/api/v1/workspaces/{seat}");
    let source = json!({"base_url":format!("{base}/repo"),"reviewer_id":reviewer.id});
    let register = |token: &str| {
        client
            .post(format!("{root}/package-sources"))
            .bearer_auth(token)
            .json(&source)
    };
    assert_eq!(
        register(&operator).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let source: Value = register(&fixture.admin_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let visible: Vec<Value> = client
        .get(format!("{base}/api/v1/package-workspaces"))
        .bearer_auth(&delegate)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0]["id"], seat.to_string());
    assert_eq!(visible[0]["can_register"], false);
    assert_eq!(visible[0]["can_stage"], false);
    assert_eq!(visible[0]["review_sources"], json!([source["id"]]));
    let hash = sha256(MODULE.as_bytes());
    let stage = |version: &str, digest: &str| {
        client.post(format!("{root}/packages")).bearer_auth(&operator)
        .json(&json!({"source_id":source["id"],"name":"ledger","version":version,"sha256":digest}))
    };
    for version in ["1/../../../other", "2", "3"] {
        assert!(
            stage(version, &hash)
                .send()
                .await
                .unwrap()
                .status()
                .is_client_error()
        );
    }
    assert_eq!(
        stage("1", &"0".repeat(64)).send().await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let package: Value = stage("1", &hash)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(package["approved_by"].is_null());
    let id = package["id"].as_str().unwrap();
    let item = format!("{root}/packages/{id}");
    let download = client
        .get(&item)
        .bearer_auth(&delegate)
        .send()
        .await
        .unwrap();
    assert_eq!(download.text().await.unwrap(), MODULE);
    let wrong = item.replace(&seat.to_string(), &fixture.seats[1].to_string());
    assert_eq!(
        client
            .get(wrong)
            .bearer_auth(&delegate)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let review = |token: &str, digest: &str| {
        client
            .post(format!("{item}/review"))
            .bearer_auth(token)
            .json(&json!({"sha256":digest,"approve":true}))
    };
    assert_eq!(
        review(&operator, &hash).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        review(&delegate, &"0".repeat(64))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        review(&delegate, &hash).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    let source_id = source["id"].as_str().unwrap().parse().unwrap();
    store
        .remove_package_source(&admin, seat, source_id)
        .await
        .unwrap();
    let delegate_actor = store.authenticate(&delegate).await.unwrap();
    assert!(
        store
            .package_workspaces(&delegate_actor)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        client
            .get(item)
            .bearer_auth(&delegate)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(store.packages(&admin, seat).await.unwrap()[0].revoked);
    assert_eq!(
        stage("1", &hash).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    server.abort();
}
