#![cfg(feature = "pdf-acceptance")]
//! Exercise the actual CLI subprocess, Bubblewrap boundary and HTTP routes.
use base64::{Engine, engine::general_purpose::STANDARD};
use openemployee_store::{KnowledgeQuery, Store};
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};
use uuid::Uuid;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres and unprivileged Linux namespaces"]
async fn file_reader_requires_review_before_search_and_hides_the_pending_upload(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("File fixture", "Publisher").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let visitor = store.add_employee(&admin, "Other").await.unwrap();
    let outsider = store.employee_session(&admin, visitor.id).await.unwrap();
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Local procedures")
        .await
        .unwrap();
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    let options = pool.connect_options();
    let database = options.get_database().unwrap();
    assert_eq!(
        database,
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    url.set_path(database);
    let mut server = Command::new(env!("CARGO_BIN_EXE_openemployee"))
        .env_clear()
        .env("DATABASE_URL", url.as_str())
        .env("TOKIO_WORKER_THREADS", "2")
        .args(["serve", "--listen", "127.0.0.1:0"])
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
    let ready = tokio::time::timeout(Duration::from_secs(15), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let host = ready
        .strip_prefix("OpenEmployee API listening on ")
        .unwrap();
    let base = format!("http://{host}/api/v1/knowledge");
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let key = Uuid::new_v4().to_string();
    let upload = |actor: &str, name: &str| {
        client.post(format!("{base}/collections/{collection}/files"))
        .bearer_auth(actor).header("idempotency-key",&key)
        .json(&json!({"name":name,"external_id":"FI-31","expected_revision":0,"title":"New supplier",
            "authority":"procedure","content_base64":STANDARD.encode(format!("# Fulfilment\nCardinalSupplier\n{}","disposable notes ".repeat(18_000)))}))
    };
    assert_eq!(
        upload(&outsider, "policy.md")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        upload(&token, "call.wav").send().await.unwrap().status(),
        400
    );
    let response = upload(&token, "policy.md")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(
        response.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("no-store")
    );
    let staged: Value = response.json().await.unwrap();
    assert_eq!(
        staged["extraction"]["records"][1]["locator"],
        "Line 2 / Fulfilment"
    );
    let id = staged["id"].as_str().unwrap();
    let review = format!("{base}/files/{id}");
    assert_eq!(
        client
            .get(&review)
            .bearer_auth(&outsider)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    let search = || KnowledgeQuery {
        query: "CardinalSupplier".into(),
        collection_id: Some(collection),
        limit: None,
    };
    assert!(
        store
            .search_knowledge(&admin, search())
            .await
            .unwrap()
            .is_empty()
    );
    let publish = |digest: &Value| {
        client
            .post(format!("{review}/publish"))
            .bearer_auth(&token)
            .json(&json!({"digest":digest}))
    };
    assert_eq!(
        publish(&json!("different")).send().await.unwrap().status(),
        409
    );
    let receipt: Value = publish(&staged["digest"])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let hits = store.search_knowledge(&admin, search()).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(receipt["object_id"], hits[0].object_id.to_string());
    let citation = hits[0].citation_id;
    let source: Value = client
        .get(format!("{base}/citations/{citation}/file"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(source["locations"][0]["method"], "native");
    server.kill().await.unwrap();
}
