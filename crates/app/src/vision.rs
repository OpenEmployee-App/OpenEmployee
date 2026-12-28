use crate::api::{ApiError, actor};
use anyhow::{Context, ensure};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use openemployee_store::{Store, VisionBinding};
use std::io::Cursor;
use uuid::Uuid;

pub async fn options(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<openemployee_store::VisionOptions>, ApiError> {
    Ok(Json(
        store
            .vision_options(&actor(&store, &headers).await?, seat)
            .await?,
    ))
}

pub async fn binding(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Option<VisionBinding>>, ApiError> {
    Ok(Json(
        store
            .vision_binding(&actor(&store, &headers).await?, seat)
            .await?,
    ))
}

pub async fn set(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Json(config): Json<VisionBinding>,
) -> Result<StatusCode, ApiError> {
    store
        .set_vision(&actor(&store, &headers).await?, seat, Some(config))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .set_vision(&actor(&store, &headers).await?, seat, None)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub fn pixels(data: &[u8]) -> anyhow::Result<String> {
    ensure!(data.len() <= 1_048_576);
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_limits(png::Limits {
        bytes: 8 * 1024 * 1024,
    });
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    ensure!(
        reader.info().animation_control.is_none()
            && reader.info().width <= 1024
            && reader.info().height <= 1024
    );
    let mut raw = vec![
        0;
        reader
            .output_buffer_size()
            .context("invalid PNG dimensions")?
    ];
    let info = reader.next_frame(&mut raw)?;
    ensure!(info.bit_depth == png::BitDepth::Eight);
    let mut rgb = Vec::with_capacity(3 * info.width as usize * info.height as usize);
    for pixel in raw[..info.buffer_size()].chunks_exact(info.color_type.samples()) {
        let (channels, alpha) = match pixel {
            [v] => ([*v; 3], 255),
            [v, a] => ([*v; 3], *a),
            [r, g, b] => ([*r, *g, *b], 255),
            [r, g, b, a] => ([*r, *g, *b], *a),
            _ => anyhow::bail!("invalid color model"),
        };
        for value in channels {
            // Composite onto white rather than transmitting invisible pixels.
            rgb.push((255 - ((255 - u16::from(value)) * u16::from(alpha)) / 255) as u8);
        }
    }
    let mut encoded = Vec::new();
    let mut encoder = png::Encoder::new(&mut encoded, info.width, info.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&rgb)?;
    ensure!(encoded.len() <= 360_000);
    Ok(format!(
        "data:image/png;base64,{}",
        STANDARD.encode(encoded)
    ))
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    use axum::{Router, routing::post};
    use openemployee_domain::integrations::{DataRule, ModelProfile};
    use openemployee_store::{
        CallOrigin, DocumentRequest, Draft, Error, ProbeResults, ProbeStart, ProbeStatus,
        RegisterModel, SeatBudget,
    };
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    fn sample() -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .add_text_chunk("Author".into(), "private-name".into())
            .unwrap();
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[255, 0, 0, 255, 0, 255, 0, 0])
            .unwrap();
        bytes
    }

    #[test]
    fn only_visible_pixels_survive_projection() {
        let url = pixels(&sample()).unwrap();
        let bytes = STANDARD.decode(url.split_once(',').unwrap().1).unwrap();
        let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
        assert!(reader.info().uncompressed_latin1_text.is_empty());
        let mut values = [0; 6];
        reader.next_frame(&mut values).unwrap();
        assert_eq!(values, [255, 0, 0, 255, 255, 255]);
        assert!(pixels(b"file.png").is_err());
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn image_specialist_needs_current_proof_and_cannot_replace_the_task_pin(
        pool: sqlx::PgPool,
    ) {
        Box::pin(review(pool, Review::Execute)).await;
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn specialist_dispatch_requires_the_same_unexpired_document_grant(pool: sqlx::PgPool) {
        Box::pin(review(pool, Review::Expired)).await;
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn specialist_dispatch_rechecks_remaining_budget_and_priority(pool: sqlx::PgPool) {
        Box::pin(review(pool, Review::Limit)).await;
    }

    #[derive(PartialEq)]
    enum Review {
        Execute,
        Expired,
        Limit,
    }

    async fn review(pool: sqlx::PgPool, scenario: Review) {
        let received = Arc::new(Mutex::new(Vec::new()));
        let calls = received.clone();
        let router=Router::new().route("/vision",post(move|Json(body):Json<Value>|{
            calls.lock().unwrap().push(body);
            async {Json(json!({"choices":[{"message":{"content":json!({"report":"Red and white."}).to_string()}}]}))}
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/vision", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let (store, admin, seat) = crate::workspace::tests::workspace_fixture(
            pool.clone(),
            "http://127.0.0.1:1",
            &["document.read", "document.image"],
        )
        .await;
        let primary: Uuid = sqlx::query_scalar("SELECT primary_model FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
        store.company_budget(&admin, 100).await.unwrap();
        let budget = |ordinary| SeatBudget {
            daily_ceiling: ordinary,
            priority_reserve: 11,
            reserve_priority: 80,
        };
        store.seat_budget(&admin, seat, budget(11)).await.unwrap();
        let specialist = store
            .register_model(
                &admin,
                RegisterModel {
                    profile: ModelProfile {
                        label: "Vision".into(),
                        model: "fixture-vision".into(),
                        endpoint: url,
                        data: DataRule::Sources {
                            names: ["model.probe", "artifact.image", "human.request"]
                                .into_iter()
                                .map(str::to_owned)
                                .collect(),
                        },
                        quote_review_tokens: Default::default(),
                        direct_task_replies: false,
                        omit_knowledge_answer_response_format: false,
                        omit_worker_response_format: false,
                        max_call_micros: Some(11),
                        teams: Default::default(),
                        seats: [seat].into(),
                    },
                    credential: None,
                },
                None,
            )
            .await
            .unwrap()
            .id;
        let bind = || {
            store.set_vision(
                &admin,
                seat,
                Some(VisionBinding {
                    profile_id: specialist,
                }),
            )
        };
        assert!(bind().await.is_err());
        let ProbeStart::Run { id, .. } = store
            .start_probe(&admin, specialist, "approve-specialist")
            .await
            .unwrap()
        else {
            unreachable!()
        };
        store
            .complete_probe(
                &admin,
                id,
                ProbeResults {
                    json_object: ProbeStatus::Verified,
                    json_schema: None,
                    image_input: ProbeStatus::Verified,
                    tool_call: ProbeStatus::Rejected,
                    context_16k_bytes: ProbeStatus::Inconclusive,
                },
            )
            .await
            .unwrap();
        bind().await.unwrap();
        let task = store
            .submit(
                &admin,
                seat,
                "Image review",
                json!({"unrelated":"sensitive task data"}),
                "vision",
            )
            .await
            .unwrap();
        let root = std::env::temp_dir().join(format!("oe-vision-{}", Uuid::new_v4()));
        let files = crate::artifacts::BlobStore::open(&root).unwrap();
        let data = sample();
        let hash = files.write(&data).await.unwrap();
        let file = store
            .save_artifact(
                &admin,
                Draft {
                    task: task.id,
                    label: "sensitive.png".into(),
                    prior: None,
                    days: 1,
                },
                &hash,
                data.len() as i64,
            )
            .await
            .unwrap();
        let request = |revision, specialist_id| DocumentRequest {
            revision,
            revision_id: file.id,
            question: "What colors?".into(),
            minutes: 10,
            specialist_id,
        };
        assert!(
            store
                .request_document_review(&admin, task.id, request(1, None))
                .await
                .is_err()
        );
        store
            .request_document_review(&admin, task.id, request(1, Some(specialist)))
            .await
            .unwrap();
        if scenario != Review::Execute {
            let lease = store.claim_live().await.unwrap().unwrap();
            let grant = store.document_access(&lease).await.unwrap().unwrap();
            let (model, _, id) = store.prepare_vision(&lease, &grant).await.unwrap();
            assert_eq!(model.id, specialist);
            assert!(matches!(
                store
                    .start_model_call(specialist, CallOrigin::Task(id))
                    .await,
                Err(Error::Denied)
            ));
            if scenario == Review::Expired {
                sqlx::query("UPDATE document_reviews SET expires_at=clock_timestamp() WHERE id=$1")
                    .bind(grant.id)
                    .execute(&pool)
                    .await
                    .unwrap();
                assert!(matches!(
                    store
                        .start_model_call(specialist, CallOrigin::Vision(id))
                        .await,
                    Err(Error::Denied)
                ));
            } else {
                store.seat_budget(&admin, seat, budget(0)).await.unwrap();
                assert!(matches!(
                    store
                        .start_model_call(specialist, CallOrigin::Vision(id))
                        .await,
                    Err(Error::Conflict(_))
                ));
            }
            let calls: i64 =
                sqlx::query_scalar("SELECT count(*) FROM model_calls WHERE reservation_id=$1")
                    .bind(id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(calls, 0);
            assert_eq!(
                store.company_spend(&admin).await.unwrap().task_reservations,
                11
            );
            assert_eq!(
                store.detail(&admin, task.id).await.unwrap().pinned_model,
                Some(primary)
            );
            assert!(received.lock().unwrap().is_empty());
            tokio::fs::remove_dir_all(root).await.unwrap();
            server.abort();
            return;
        }
        let runtime = crate::execute::Runtime::new(std::time::Duration::from_secs(3))
            .unwrap()
            .with_files(files);
        runtime.step(&store, None).await.unwrap();
        let answer = store
            .document_review(&admin, task.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(answer.model_id, Some(specialist));
        assert_eq!(answer.report.as_deref(), Some("Red and white."));
        assert_eq!(
            store.detail(&admin, task.id).await.unwrap().pinned_model,
            Some(primary)
        );
        let billed: Vec<Uuid> =
            sqlx::query_scalar("SELECT profile_id FROM model_reservations WHERE task_id=$1")
                .bind(task.id)
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(billed, [specialist]);
        let sent = received.lock().unwrap()[0].clone();
        assert_eq!(
            sent["messages"][1]["content"][1]["image_url"]["url"],
            pixels(&data).unwrap()
        );
        assert!(!sent.to_string().contains("sensitive"));
        store
            .request_document_review(&admin, task.id, request(2, Some(specialist)))
            .await
            .unwrap();
        sqlx::query("UPDATE model_probes SET completed_at=now()-interval '31 days'")
            .execute(&pool)
            .await
            .unwrap();
        runtime.step(&store, None).await.unwrap();
        assert_eq!(received.lock().unwrap().len(), 1);
        assert_eq!(
            store.detail(&admin, task.id).await.unwrap().task.state,
            "waiting"
        );
        store.set_vision(&admin, seat, None).await.unwrap();
        assert!(
            store
                .document_review(&admin, task.id)
                .await
                .unwrap()
                .is_none()
        );
        tokio::fs::remove_dir_all(root).await.unwrap();
        server.abort();
    }
}
