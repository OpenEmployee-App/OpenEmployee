use super::*;
use axum::{
    extract::{OriginalUri, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use openemployee_store::{BindSource, Keyring, NewSource, SelectSource};
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{Arc, Mutex},
};

struct Fixture {
    bytes: Vec<u8>,
    revision: u32,
    denied: bool,
    moved: bool,
    downloads: usize,
}

async fn drive(
    State(data): State<Arc<Mutex<Fixture>>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let mut file = data.lock().unwrap();
    let personal = headers[header::AUTHORIZATION] == "Bearer drive-reader-fixture";
    if !personal {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer drive-index-fixture");
    }
    assert_eq!(query["supportsAllDrives"], "true");
    let descriptor = json!({
        "id":"Clip","name":"Dock briefing","mimeType":"audio/wav","version":file.revision.to_string(),
        "parents":[if file.moved {"Elsewhere"}else{"Dock"}],"trashed":false,
        "capabilities":{"canDownload":true},"size":file.bytes.len().to_string(),
        "sha256Checksum":openemployee_domain::sha256(&file.bytes),"modifiedTime":"2026-09-15T10:00:00Z"
    });
    if uri.path() == "/drive/v3/files" {
        assert!(!personal);
        assert!(query["q"].starts_with("'Dock' in parents and trashed = false and "));
        let files = if file.moved || !query["q"].contains("audio/wav") {
            vec![]
        } else {
            vec![descriptor]
        };
        return Json(json!({"files":files})).into_response();
    }
    assert_eq!(uri.path(), "/drive/v3/files/Clip");
    if personal && file.denied {
        return StatusCode::FORBIDDEN.into_response();
    }
    if query.get("alt").is_some_and(|v| v == "media") {
        assert!(personal);
        file.downloads += 1;
        return file.bytes.clone().into_response();
    }
    Json(descriptor).into_response()
}

struct Instance {
    key: PathBuf,
    database: url::Url,
}
impl Drop for Instance {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.key);
    }
}
impl Instance {
    fn new(pool: &sqlx::PgPool) -> Self {
        let key = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let mut fd = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&key)
            .unwrap();
        fd.write_all(Keyring::generate().as_ref()).unwrap();
        let mut database = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
        let opts = pool.connect_options();
        let name = opts.get_database().unwrap();
        assert_ne!(name, "postgres");
        database.set_path(name);
        Self { key, database }
    }
    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_openemployee"));
        cmd.env_clear()
            .env("DATABASE_URL", self.database.as_str())
            .env("OPENEMPLOYEE_CREDENTIAL_KEY_FILE", &self.key)
            .env("TOKIO_WORKER_THREADS", "2")
            .kill_on_drop(true);
        if let Some(path) = std::env::var_os("OPENEMPLOYEE_READER_TOOLS") {
            cmd.env("OPENEMPLOYEE_READER_TOOLS", path);
        }
        cmd
    }
    async fn api(&self) -> (tokio::process::Child, String) {
        let mut server = self
            .command()
            .args(["serve", "--listen", "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
        let banner = tokio::time::timeout(Duration::from_secs(60), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let host = banner
            .strip_prefix("OpenEmployee API listening on ")
            .unwrap();
        (server, format!("http://{host}/api/v1/knowledge"))
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres, FFmpeg and unprivileged namespaces"]
async fn drive_scan_consent_review_and_loss_of_authority(pool: sqlx::PgPool) {
    let instance = Instance::new(&pool);
    let key = Keyring::load(&instance.key).unwrap();
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Media", "Owner").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(owner.id())
        .execute(&pool)
        .await
        .unwrap();
    store.company_budget(&owner, 500).await.unwrap();
    let data = Arc::new(Mutex::new(Fixture {
        bytes: generate(&[
            "sine=frequency=512:duration=65",
            "-ar",
            "16000",
            "-f",
            "wav",
        ]),
        revision: 1,
        denied: false,
        moved: false,
        downloads: 0,
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/drive/v3/{*path}", get(drive))
        .with_state(data.clone())
        .route("/encode", post(embed))
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024));
    let mock = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let connection = store
        .register_knowledge_source(
            &owner,
            NewSource {
                label: "Files".into(),
                provider: "google.drive".into(),
                endpoint: format!("{origin}/drive/v3"),
                index_credential: Some("drive-index-fixture".into()),
            },
            Some(&key),
        )
        .await
        .unwrap();
    let collection = store
        .select_source(
            &owner,
            connection,
            SelectSource {
                label: "Shipping".into(),
                external_id: "Dock".into(),
                synchronized: true,
            },
        )
        .await
        .unwrap();
    let employee = store.add_employee(&owner, "Coworker").await.unwrap();
    let coworker = store.employee_session(&owner, employee.id).await.unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(employee.id)
        .execute(&pool)
        .await
        .unwrap();
    store
        .set_collection_grant(
            &owner,
            collection,
            1,
            employee.id,
            Some(openemployee_store::CollectionGrant {
                principal_id: employee.id,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    store
        .bind_source_identity(
            &owner,
            connection,
            BindSource {
                principal_id: owner.id(),
                subject: "Dock reader".into(),
                credential: "drive-reader-fixture".into(),
                expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
            },
            &key,
        )
        .await
        .unwrap();
    let profile=store.register_model(&owner,RegisterModel{
        profile:serde_json::from_value(json!({"label":"Aligned fixture","model":"aligned",
        "endpoint":format!("{origin}/encode"),"data":{"scope":"all_authorized"},"max_call_micros":2})).unwrap(),
        credential:None,
    },None).await.unwrap().id;
    let scan = async || {
        sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
            .bind(collection)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            instance
                .command()
                .args(["knowledge-poller", "--once"])
                .status()
                .await
                .unwrap()
                .success()
        );
        let status = store.sync_status(&owner, collection).await.unwrap();
        assert_eq!(status.state, "current");
        status.indexed
    };
    assert_eq!(scan().await, 0);
    let (mut server, api) = instance.api().await;
    let root = format!("{api}/collections/{collection}/media");
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(90))
        .build()
        .unwrap();
    let config = expect_json(
        http.put(&root)
            .bearer_auth(&token)
            .json(&json!({"settings":{
                "profile_id":profile,"dimensions":2,"model_revision":"fixture-v1"
            }}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(scan().await, 1);
    let consent = || json!({"configuration":config["configuration"],"process":true,"recording":true,"request_id":Uuid::new_v4()});
    let send = async |url: &str, body: Value| {
        http.post(url)
            .bearer_auth(&token)
            .json(&body)
            .send()
            .await
            .unwrap()
    };
    let preview = async || {
        expect_json(
            send(
                &format!("{root}/drive/preview"),
                json!({
                    "external_id":"Clip","configuration":config["configuration"]
                }),
            )
            .await,
        )
        .await
    };
    let stage = async |source: &Value, consent: Value| {
        send(
            &format!("{root}/drive/reviews"),
            json!({"source":source,"consent":consent}),
        )
        .await
    };
    let first = preview().await;
    assert_eq!(first["version"], "1");
    assert_eq!(first["url"], "https://drive.google.com/file/d/Clip/view");
    for field in ["recording", "process"] {
        let mut invalid = consent();
        invalid[field] = json!(false);
        assert!(stage(&first, invalid).await.status().is_client_error());
    }
    let mut tampered = first.clone();
    tampered["version"] = json!("2");
    assert_eq!(
        stage(&tampered, consent()).await.status(),
        StatusCode::CONFLICT
    );
    assert!(send(&format!("{root}/reviews"),json!({
        "file":{"format":"wav","content_base64":"QQ=="},"title":"Forged","expected_revision":1,
        "external_id":"Clip","consent":consent()
    })).await.status().is_client_error());
    assert_eq!(data.lock().unwrap().downloads, 0);
    let mut timed = consent();
    timed["transcribe"] = json!(true);
    let item = expect_json(stage(&first, timed).await).await;
    assert_eq!(item["payload"]["drive"], first);
    assert_eq!(item["payload"]["segments"].as_array().unwrap().len(), 6);
    let cues = &item["payload"]["segments"][2]["transcript"];
    assert_eq!(cues[0]["start_ms"], 20125);
    assert_eq!(cues[1]["end_ms"], 24215);
    assert!(!item.to_string().contains("content_base64"));
    assert_eq!(
        item["coverage"],
        json!({"kind":"audio","intervals_ms":[[0,60000]],"gaps_ms":[],"truncated":true})
    );
    let publish = async |review: &Value, accept: bool| {
        send(
            &format!(
                "{api}/media/reviews/{}/publish",
                review["id"].as_str().unwrap()
            ),
            json!({"digest":review["digest"],"accept_partial":accept}),
        )
        .await
    };
    let query = async |phrase: &str| {
        expect_json(
            send(
                &format!("{root}/search"),
                json!({"text":phrase,"consent":consent()}),
            )
            .await,
        )
        .await
    };
    let search = async || query("Clip").await;
    let pending_reviews = async || {
        expect_json(
            http.get(format!("{root}/reviews"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap(),
        )
        .await
    };
    assert_eq!(search().await["hits"], json!([]));
    assert_eq!(query("Quayside").await["hits"], json!([]));
    assert_eq!(publish(&item, false).await.status(), StatusCode::CONFLICT);
    data.lock().unwrap().denied = true;
    assert_eq!(pending_reviews().await, json!([]));
    assert!(publish(&item, true).await.status().is_client_error());
    data.lock().unwrap().denied = false;
    assert_eq!(pending_reviews().await[0]["digest"], item["digest"]);
    let published = expect_json(publish(&item, true).await).await;
    assert_eq!(published["revision"], first["revision"]);
    assert_eq!(expect_json(publish(&item, true).await).await, published);
    let result = search().await;
    let hits = result["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2);
    assert_ne!(hits[0]["sample_id"], hits[1]["sample_id"]);
    for sample in hits {
        assert_eq!(sample["hit"]["citation_id"], first["citation_id"]);
        assert_eq!(sample["hit"]["url"], first["url"]);
        assert_eq!(sample["hit"]["source_revision"], first["source_revision"]);
        assert_eq!(sample["coverage"], item["coverage"]);
        assert_eq!(sample["source_sha256"], first["sha256"]);
    }
    let result = query("Quayside").await;
    let aligned = &result["hits"][0];
    assert_eq!(result["hits"].as_array().unwrap().len(), 1);
    assert_eq!(aligned["transcript"], *cues);
    assert_eq!(aligned["location"]["start_ms"], 20000);
    assert_eq!(aligned["similarity"], 0.);
    let evidence = format!(
        "{api}/citations/{}/media",
        aligned["sample_id"].as_str().unwrap()
    );
    let read = async || {
        http.get(&evidence)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
    };
    let proof = expect_json(read().await).await;
    assert!(
        http.get(&evidence)
            .bearer_auth(&coworker)
            .send()
            .await
            .unwrap()
            .status()
            .is_client_error()
    );
    assert!(
        http.post(format!("{root}/search"))
            .bearer_auth(&coworker)
            .json(&json!({"text":"Clip","consent":consent()}))
            .send()
            .await
            .unwrap()
            .status()
            .is_client_error()
    );
    assert_eq!(proof["citation_id"], first["citation_id"]);
    assert_eq!(proof["locator"], aligned["location"]);
    assert_eq!(proof["transcript"], *cues);
    assert_eq!(proof["coverage"], item["coverage"]);
    assert_eq!(data.lock().unwrap().downloads, 1);
    data.lock().unwrap().denied = true;
    assert!(read().await.status().is_client_error());
    assert_eq!(query("Quayside").await["hits"], json!([]));
    assert_eq!(search().await["hits"], json!([]));
    data.lock().unwrap().denied = false;
    assert_eq!(search().await["hits"].as_array().unwrap().len(), 2);
    data.lock().unwrap().revision = 2;
    assert_eq!(scan().await, 1);
    assert!(read().await.status().is_client_error());
    assert!(publish(&item, true).await.status().is_client_error());
    assert_eq!(search().await["hits"], json!([]));
    let second = preview().await;
    assert_ne!(first["citation_id"], second["citation_id"]);
    assert!(stage(&first, consent()).await.status().is_client_error());
    let pending = expect_json(stage(&second, consent()).await).await;
    data.lock().unwrap().moved = true;
    assert_eq!(scan().await, 0);
    assert!(publish(&pending, true).await.status().is_client_error());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM knowledge_drive_samples")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM knowledge_media_reviews WHERE publication IS NULL"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
    assert_eq!(data.lock().unwrap().downloads, 2);
    data.lock().unwrap().moved = false;
    assert_eq!(scan().await, 1);
    assert!(publish(&pending, true).await.status().is_client_error());
    assert_eq!(search().await["hits"], json!([]));
    let restored = preview().await;
    let fresh = expect_json(stage(&restored, consent()).await).await;
    assert!(fresh["payload"]["segments"][2].get("transcript").is_none());
    expect_json(publish(&fresh, true).await).await;
    assert_eq!(query("Quayside").await["hits"], json!([]));
    assert_eq!(search().await["hits"].as_array().unwrap().len(), 2);
    expect_json(
        http.put(&root)
            .bearer_auth(&token)
            .json(&json!({"expected":config["configuration"],"settings":null}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(scan().await, 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM knowledge_drive_samples")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(data.lock().unwrap().downloads, 3);
    server.kill().await.unwrap();
    mock.abort();
}
