#![cfg(feature = "pdf-acceptance")]
//! Real networkless decoding, synthetic provider vectors. No hosted model or
//! vendor account is required. Run against a disposable PostgreSQL server.
use axum::{Json, Router, extract::DefaultBodyLimit, routing::post};
use base64::{Engine, engine::general_purpose::STANDARD};
use openemployee_store::{RegisterModel, Store};
use serde_json::{Value, json};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};
use uuid::Uuid;

#[path = "media_retrieval/drive.rs"]
mod drive;

fn generate(args: &[&str]) -> Vec<u8> {
    let ffmpeg = std::env::var_os("OPENEMPLOYEE_READER_TOOLS")
        .map(|root| PathBuf::from(root).join("usr/bin/ffmpeg"))
        .unwrap_or_else(|| PathBuf::from("/usr/bin/ffmpeg"));
    let output = std::process::Command::new(ffmpeg)
        .env_clear()
        .args(["-v", "error", "-threads", "1", "-f", "lavfi", "-i"])
        .args(args)
        .arg("pipe:1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "failed to generate a synthetic fixture"
    );
    output.stdout
}

fn page() -> Vec<u8> {
    use std::fmt::Write;
    let stream = "0.2 0.5 0.4 rg 10 10 180 160 re f";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_owned(),
        format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut xref = String::from("xref\n0 5\n0000000000 65535 f \n");
    for (index, object) in objects.iter().enumerate() {
        writeln!(xref, "{:010} 00000 n ", pdf.len()).unwrap();
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", index + 1).unwrap();
    }
    let offset = pdf.len();
    writeln!(
        pdf,
        "{xref}trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{offset}\n%%EOF"
    )
    .unwrap();
    pdf.into_bytes()
}

async fn expect_json(response: reqwest::Response) -> Value {
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn embed(Json(request): Json<Value>) -> Json<Value> {
    assert_eq!(request["model"], "aligned");
    assert_eq!(request["model_revision"], "fixture-v1");
    assert!(request.get("collection_id").is_none() && request.get("title").is_none());
    let mut vectors = vec![];
    for (index, item) in request["input"].as_array().unwrap().iter().enumerate() {
        let vector = match item["type"].as_str().unwrap() {
            "image" => {
                let bytes = STANDARD
                    .decode(item["content_base64"].as_str().unwrap())
                    .unwrap();
                assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
                assert!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()) <= 320);
                [1, 0]
            }
            "audio" => {
                let bytes = STANDARD
                    .decode(item["content_base64"].as_str().unwrap())
                    .unwrap();
                assert_eq!(&bytes[..4], b"RIFF");
                assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 16000);
                assert!(bytes.len() <= 320044);
                [0, 1]
            }
            "text" => [1, 0],
            _ => panic!("unexpected input modality"),
        };
        vectors.push(json!({"index":index,"embedding":vector,"description":format!("Reviewed example {index}")}));
        if request["transcribe"] == true {
            assert_eq!(item["type"], "audio");
            vectors[index]["transcript"] = if request["input"].as_array().unwrap().len() == 1 {
                json!([{"start_ms":0,"end_ms":1001,"text":"Out of range"}])
            } else if index == 2 {
                json!([{"start_ms":125,"end_ms":895,"text":"Quayside dispatch"},
                        {"start_ms":2050,"end_ms":4215,"text":"Review Thursday"}])
            } else {
                json!([])
            };
        }
    }
    vectors.reverse(); // Attach processor output by input index, not response order.
    Json(
        json!({"model_revision":"fixture-v1","data":vectors,"usage":{"prompt_tokens":25,"total_tokens":25}}),
    )
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres, FFmpeg, Poppler and unprivileged namespaces"]
async fn isolated_reader_publishes_only_reviewed_samples_and_preserves_locators(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Media", "Publisher").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    store.company_budget(&admin, 500).await.unwrap();
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Media")
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/encode", listener.local_addr().unwrap());
    let model = Router::new()
        .route("/encode", post(embed))
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024));
    let mock = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: serde_json::from_value(
                    json!({"label":"Aligned fixture","model":"aligned",
            "endpoint":endpoint,"data":{"scope":"all_authorized"},"max_call_micros":2}),
                )
                .unwrap(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    let current: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        pool.connect_options().get_database(),
        Some(current.as_str())
    );
    url.set_path(&current);
    let mut command = Command::new(env!("CARGO_BIN_EXE_openemployee"));
    command
        .env_clear()
        .env("DATABASE_URL", url.as_str())
        .env("TOKIO_WORKER_THREADS", "2")
        .args(["serve", "--listen", "127.0.0.1:0"])
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    if let Some(path) = std::env::var_os("OPENEMPLOYEE_READER_TOOLS") {
        command.env("OPENEMPLOYEE_READER_TOOLS", path);
    }
    let mut server = command.spawn().unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
    let banner = tokio::time::timeout(Duration::from_secs(60), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let host = banner
        .strip_prefix("OpenEmployee API listening on ")
        .unwrap();
    let api = format!("http://{host}/api/v1/knowledge");
    let root = format!("{api}/collections/{collection}/media");
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(110))
        .build()
        .unwrap();
    let config: Value = http
        .put(&root)
        .bearer_auth(&token)
        .json(&json!({"settings":{
            "profile_id":profile,"dimensions":2,"model_revision":"fixture-v1"
        }}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let consent = || json!({"configuration":config["configuration"],"process":true,"recording":true,"request_id":Uuid::new_v4()});
    let sources = [
        (
            "png",
            generate(&[
                "color=red:size=64x48",
                "-frames:v",
                "1",
                "-c:v",
                "png",
                "-f",
                "image2pipe",
            ]),
            5,
        ),
        ("pdf", page(), 5),
        (
            "wav",
            generate(&[
                "sine=frequency=512:duration=65",
                "-ar",
                "44100",
                "-f",
                "wav",
            ]),
            6,
        ),
        (
            "webm",
            generate(&[
                "testsrc2=size=96x64:rate=2:duration=12",
                "-c:v",
                "libvpx-vp9",
                "-threads",
                "1",
                "-deadline",
                "realtime",
                "-f",
                "webm",
            ]),
            3,
        ),
    ];
    for (kind, bytes, n) in sources {
        let file = json!({"format":kind,"content_base64":STANDARD.encode(&bytes)});
        let mut input = json!({"file":file,"external_id":kind,"expected_revision":0,"title":format!("Fixture {kind}"),"consent":consent()});
        if kind == "wav" {
            input["consent"]["transcribe"] = json!(true);
        }
        let reply = http
            .post(format!("{root}/reviews"))
            .bearer_auth(&token)
            .json(&input)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200, "{kind}");
        let item: Value = reply.json().await.unwrap();
        let review = &item["payload"];
        assert_eq!(
            review["source"]["sha256"],
            openemployee_domain::sha256(&bytes)
        );
        let rows = review["segments"].as_array().unwrap();
        assert_eq!(rows.len(), n, "{kind}");
        if kind == "wav" {
            assert_eq!(rows[1]["transcript"], json!([]));
            assert_eq!(rows[2]["transcript"][0]["start_ms"], 20125);
            assert_eq!(rows[2]["transcript"][1]["end_ms"], 24215);
        } else {
            assert!(rows.iter().all(|row| row.get("transcript").is_none()));
        }
        assert_eq!(review["truncated"], kind == "wav");
        assert!(!item.to_string().contains("content_base64"));
        match kind {
            "webm" => assert_eq!(
                item["coverage"],
                json!({"kind":"video","sample_times_ms":[0,5000,10000],
                "soundtrack_indexed":false,"truncated":false})
            ),
            "wav" => assert_eq!(
                item["coverage"],
                json!({"kind":"audio","intervals_ms":[[0,60000]],
                "gaps_ms":[],"truncated":true})
            ),
            _ => assert!(item.get("coverage").is_none()),
        }
        match kind {
            "webm" => assert_eq!(rows[2]["locator"]["at_ms"], 10000),
            "pdf" => assert_eq!(rows[0]["locator"]["page"], 1),
            "wav" => assert_eq!(rows[5]["locator"]["end_ms"], 60000),
            _ => assert!(rows[0]["locator"]["region"].is_array()),
        }
        let publish = format!(
            "{api}/media/reviews/{}/publish",
            item["id"].as_str().unwrap()
        );
        http.post(publish)
            .bearer_auth(&token)
            .json(&json!({"digest":item["digest"],"accept_partial":true}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    let result: Value = http
        .post(format!("{root}/search"))
        .bearer_auth(&token)
        .json(&json!({"consent":consent(),"text":"webm"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(result["hits"][0]["hit"]["external_id"], "webm");
    assert!(result["comparison_coverage"].is_null());
    assert_eq!(
        result["hits"][0]["coverage"]["sample_times_ms"],
        json!([0, 5000, 10000])
    );
    assert_eq!(result["hits"][0]["coverage"]["soundtrack_indexed"], false);
    assert_eq!(result["original_retained"], false);
    let spoken = expect_json(
        http.post(format!("{root}/search"))
            .bearer_auth(&token)
            .json(&json!({"consent":consent(),"text":"Quayside"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let first = &spoken["hits"][0];
    assert_eq!(first["hit"]["external_id"], "wav");
    assert_eq!(first["similarity"], 0.);
    assert_eq!(first["location"]["start_ms"], 20000);
    assert_eq!(first["transcript"][0]["start_ms"], 20125);
    assert_eq!(first["transcript"][1]["start_ms"], 22050);
    let proof = expect_json(
        http.get(format!(
            "{api}/citations/{}/media",
            first["sample_id"].as_str().unwrap()
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(proof["transcript"], first["transcript"]);
    // A short final clip must not inherit the ten-second maximum as its duration.
    let short = generate(&["sine=frequency=512:duration=1", "-ar", "16000", "-f", "wav"]);
    let mut once = consent();
    once["transcribe"] = json!(true);
    let invalid = http
        .post(format!("{root}/reviews"))
        .bearer_auth(&token)
        .json(
            &json!({"title":"One second","external_id":"short","expected_revision":0,
            "consent":once,"file":{"format":"wav","content_base64":STANDARD.encode(short)}}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), 409);
    assert!(
        store
            .pending_media(&admin, collection)
            .await
            .unwrap()
            .is_empty()
    );
    let paid:i64=sqlx::query_scalar("SELECT sum(input_tokens)::bigint FROM model_calls WHERE purpose IN ('media_index','media_query') AND status='success'")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(paid, 150);
    server.kill().await.unwrap();
    mock.abort();
}
