//! Neither user uploads nor source credentials are sent to the decoder's
//! model endpoint. It receives only a verified, bounded batch of projections.
use super::*;
use crate::{api::CredentialKey, documents::files::samples, inference::Meter};
use axum::{Extension, extract::DefaultBodyLimit};
use base64::{Engine, engine::general_purpose::STANDARD};
use openemployee_store::media::DriveRequest;
use openemployee_store::{
    CallStatus, Error, Human,
    file::MAX_BYTES,
    media::{Consent, Coverage, InputKind, Locator, Review, Run, Scope, Segment, Source, Update},
};
use std::time::{Duration, Instant};

mod drive;

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route("/collections/{id}/media", get(options).put(configure))
        .route("/collections/{id}/media/reviews", get(pending).post(stage))
        .route(
            "/collections/{id}/media/drive/preview",
            post(drive::preview),
        )
        .route("/collections/{id}/media/drive/reviews", post(drive::stage))
        .route("/collections/{id}/media/search", post(search))
        .route("/media/reviews/{id}", delete(discard))
        .route("/media/reviews/{id}/publish", post(publish))
        .route("/citations/{id}/media", get(provenance))
        .layer(DefaultBodyLimit::max(12 * 1024 * 1024))
}

async fn options(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let mut data = store
        .media_options(&actor(&store, &headers).await?, id)
        .await?;
    data["formats"] = json!(samples::FORMATS);
    data["max_bytes"] = json!(MAX_BYTES);
    Ok(Json(data))
}
async fn configure(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<Update>,
) -> Result<Json<Value>, ApiError> {
    let id = store
        .configure_media(&actor(&store, &headers).await?, id, req)
        .await?;
    Ok(Json(json!({"configuration":id})))
}
async fn pending(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
) -> Result<Json<Vec<Review>>, ApiError> {
    let who = actor(&store, &headers).await?;
    drive::refresh(&store, &who, &key, id, DriveRequest::Pending).await?;
    Ok(Json(store.pending_media(&who, id).await?))
}
async fn provenance(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    if let Some((collection, item)) = store.drive_sample_target(&who, id).await? {
        drive::verify(&store, &who, &key, collection, &item).await?;
    }
    Ok(Json(store.media_provenance(&who, id).await?))
}
async fn discard(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    store
        .discard_media(&actor(&store, &headers).await?, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    digest: String,
    #[serde(default)]
    accept_partial: bool,
}
async fn publish(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    Json(req): Json<Approval>,
) -> Result<Json<Publication>, ApiError> {
    let who = actor(&store, &headers).await?;
    if let Some((collection, external)) = store.drive_review_target(&who, id).await? {
        drive::verify(&store, &who, &key, collection, &external).await?;
    }
    Ok(Json(
        store
            .publish_media(&who, id, &req.digest, req.accept_partial)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    format: String,
    content_base64: String,
}
impl Upload {
    fn decode(self) -> Result<(String, Vec<u8>), ApiError> {
        if !samples::FORMATS.contains(&self.format.as_str()) {
            return Err(ApiError::BadInput("Unsupported media format."));
        }
        let bytes = STANDARD
            .decode(self.content_base64)
            .map_err(|_| ApiError::BadInput("Invalid media upload."))?;
        if !(1..=MAX_BYTES).contains(&bytes.len()) {
            return Err(ApiError::BadInput(
                "Media must be between 1 byte and 8 MiB.",
            ));
        }
        Ok((self.format, bytes))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stage {
    consent: Consent,
    file: Upload,
    external_id: String,
    expected_revision: i64,
    title: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    consent: Consent,
    file: Option<Upload>,
    text: Option<String>,
    limit: Option<usize>,
}

struct Projected {
    segments: Vec<Segment>,
    inputs: Vec<Value>,
    truncated: bool,
}

async fn project(format: &str, bytes: Vec<u8>) -> Result<Projected, ApiError> {
    let projection = samples::read(format, bytes)
        .await
        .map_err(|_| ApiError::BadInput("The isolated reader could not sample this media."))?;
    let mut inputs = vec![];
    let mut segments = vec![];
    for sample in projection.samples {
        let (kind, mime) = if matches!(sample.locator, Locator::Audio { .. }) {
            ("audio", "audio/wav")
        } else {
            ("image", "image/png")
        };
        let normalized = STANDARD
            .decode(&sample.data)
            .map_err(|_| Error::Invalid("media sample"))?;
        segments.push(Segment {
            description: sample.locator.label(),
            locator: sample.locator,
            projection_sha256: openemployee_domain::sha256(&normalized),
            transcript: None,
        });
        inputs.push(json!({"type":kind,"mime_type":mime,"content_base64":sample.data}));
    }
    Ok(Projected {
        inputs,
        segments,
        truncated: projection.truncated,
    })
}

struct Encoded {
    run: Run,
    vectors: Vec<Vec<f32>>,
    segments: Vec<Segment>,
    truncated: bool,
}

async fn encode(
    store: &Store,
    human: &Human,
    key: &CredentialKey,
    scope: Scope,
    mut data: Projected,
) -> Result<Encoded, ApiError> {
    let run = store.reserve_media(human, scope).await?;
    let model = &run.permit.model;
    let credential = model.credential(key.0.as_deref())?;
    let token = credential.as_deref().map(String::as_str);
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(60))
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| ApiError::BadInput("Media processor unavailable."))?;
    let mut body = json!({"model":model.profile.model,"model_revision":run.model_revision,
            "input":data.inputs,"dimensions":run.dimensions,"encoding_format":"float"});
    if run.transcribe() {
        body["transcribe"] = json!(true);
    }
    let mut request = client
        .post(openemployee_store::checked_endpoint(
            &model.profile.endpoint,
        )?)
        .json(&body);
    if let Some(value) = token {
        request = request.bearer_auth(value);
    }
    let meter = Meter {
        store,
        profile: model.id,
        origin: run.permit.origin,
    };
    let vectors = meter
        .send(request, 4 * 1024 * 1024, token, |status, body| {
            if !status.is_some_and(|s| s.is_success()) {
                return (CallStatus::Unavailable, None);
            }
            let parsed = body.and_then(|body| {
                if body["model_revision"] != run.model_revision {
                    return None;
                }
                let items = body["data"].as_array()?;
                if items.len() != data.inputs.len() {
                    return None;
                }
                let mut output = vec![None; items.len()];
                for row in items {
                    let index = usize::try_from(row["index"].as_u64()?).ok()?;
                    let vector: Vec<f32> = serde_json::from_value(row["embedding"].clone()).ok()?;
                    if !openemployee_store::hybrid::valid_vector(&vector, run.dimensions)
                        || output.get_mut(index)?.replace(vector).is_some()
                    {
                        return None;
                    }
                    if run.transcribe() {
                        let cues = serde_json::from_value(row.get("transcript")?.clone()).ok()?;
                        data.segments.get_mut(index)?.align_transcript(cues)?;
                    }
                    if let (Some(segment), Some(caption)) =
                        (data.segments.get_mut(index), row.get("description"))
                    {
                        let text = caption.as_str()?.trim();
                        if text.is_empty() || text.len() > 512 || text.chars().any(char::is_control)
                        {
                            return None;
                        }
                        segment.description = text.into();
                    }
                }
                output.into_iter().collect::<Option<Vec<_>>>()
            });
            if parsed.is_some() {
                (CallStatus::Success, parsed)
            } else {
                (CallStatus::Invalid, None)
            }
        })
        .await?
        .ok_or(Error::Conflict(
            "media processor unavailable or incompatible with the pinned revision",
        ))?;
    Ok(Encoded {
        run,
        vectors,
        segments: data.segments,
        truncated: data.truncated,
    })
}

async fn stage(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(collection): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    Json(req): Json<Stage>,
) -> Result<Json<Review>, ApiError> {
    let who = actor(&store, &headers).await?;
    let (format, bytes) = req.file.decode()?;
    let source = Source {
        external_id: req.external_id,
        title: req.title,
        expected_revision: req.expected_revision,
        sha256: openemployee_domain::sha256(&bytes),
    };
    let scope = store
        .media_scope(
            &who,
            collection,
            req.consent,
            InputKind::from_format(&format)?,
            Some(source),
        )
        .await?;
    let samples = project(&format, bytes).await?;
    let result = encode(&store, &who, &key, scope, samples).await?;
    Ok(Json(
        store
            .stage_media(
                &who,
                &result.run,
                result.segments,
                result.vectors,
                result.truncated,
            )
            .await?,
    ))
}

async fn search(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(collection): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    Json(req): Json<Search>,
) -> Result<Json<Value>, ApiError> {
    let started = Instant::now();
    let who = actor(&store, &headers).await?;
    let limit = req.limit.unwrap_or(8);
    if !(1..=24).contains(&limit) {
        return Err(Error::Invalid("media result limit").into());
    }
    let (scope, data) = match (req.text.as_deref(), req.file) {
        (Some(text), None)
            if !text.is_empty()
                && text.trim() == text
                && text.len() <= 512
                && !text.chars().any(char::is_control) =>
        {
            let scope = store
                .media_scope(&who, collection, req.consent, InputKind::Text, None)
                .await?;
            (
                scope,
                Projected {
                    inputs: vec![json!({"type":"text","text":text})],
                    segments: vec![],
                    truncated: false,
                },
            )
        }
        (None, Some(file)) => {
            let (format, bytes) = file.decode()?;
            let scope = store
                .media_scope(
                    &who,
                    collection,
                    req.consent,
                    InputKind::from_format(&format)?,
                    None,
                )
                .await?;
            (scope, project(&format, bytes).await?)
        }
        _ => {
            return Err(ApiError::BadInput(
                "Supply one short phrase or one media file.",
            ));
        }
    };
    let result = encode(&store, &who, &key, scope, data).await?;
    drive::refresh(
        &store,
        &who,
        &key,
        collection,
        DriveRequest::Search(req.text.as_deref()),
    )
    .await?;
    let hits = store
        .search_media(
            &who,
            &result.run,
            req.text.as_deref(),
            result.vectors,
            limit,
            started,
        )
        .await?;
    let comparison = Coverage::from_segments(&result.segments, result.truncated);
    Ok(Json(
        json!({"hits":hits,"truncated":result.truncated,"original_retained":false,
            "comparison_coverage":comparison}),
    ))
}
