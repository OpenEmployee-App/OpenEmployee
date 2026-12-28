//! Local FILE provider: hand the bounded upload to an isolated parser and
//! stage its result under the publishing human's exact collection binding.
use super::*;
use crate::documents::files::{FORMATS, extract};
use axum::extract::DefaultBodyLimit;
use base64::{Engine, engine::general_purpose::STANDARD};
use openemployee_store::{
    KnowledgeUse,
    file::{FileMetadata, FileReview, FileStart, MAX_BYTES},
};

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route("/files", get(capabilities))
        .route(
            "/collections/{collection}/files",
            get(pending)
                .post(stage)
                .layer(DefaultBodyLimit::max(12 * 1024 * 1024)),
        )
        .route("/files/{id}", get(review).delete(discard))
        .route("/files/{id}/publish", post(publish))
        .route("/citations/{id}/file", get(provenance))
}

async fn pending(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(page): Query<Cursor>,
) -> Result<Json<Vec<Value>>, ApiError> {
    Ok(Json(
        store
            .pending_file_reviews(&actor(&store, &headers).await?, id, page.before)
            .await?,
    ))
}

async fn capabilities(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    actor(&store, &headers).await?;
    Ok(Json(
        json!({"provider":"file","formats":FORMATS,"max_bytes":MAX_BYTES,"review_hours":24,
        "review_required":true,"retain_original":false}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    name: String,
    external_id: String,
    title: String,
    expected_revision: i64,
    authority: KnowledgeUse,
    content_base64: String,
    #[serde(default)]
    allow_transcription: bool,
}

async fn stage(
    State(store): State<Store>,
    Path(collection): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<Upload>,
) -> Result<Json<FileReview>, ApiError> {
    let human = actor(&store, &headers).await?;
    let key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or(ApiError::BadInput(
            "Use a UUID Idempotency-Key for the upload.",
        ))?;
    let format = input
        .name
        .rsplit_once('.')
        .map(|(_, s)| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !FORMATS.contains(&format.as_str()) {
        return Err(ApiError::BadInput("Unsupported file type."));
    }
    if matches!(format.as_str(), "wav" | "mp3" | "flac" | "ogg") && !input.allow_transcription {
        return Err(ApiError::BadInput(
            "Confirm transcription is authorized for this recording.",
        ));
    }
    let bytes = STANDARD
        .decode(&input.content_base64)
        .map_err(|_| ApiError::BadInput("Invalid base64 file."))?;
    let metadata = FileMetadata {
        name: input.name,
        format: format.clone(),
        bytes: bytes.len(),
        sha256: openemployee_domain::sha256(&bytes),
        title: input.title,
        external_id: input.external_id,
        expected_revision: input.expected_revision,
        authority: input.authority,
        allow_transcription: input.allow_transcription,
    };
    let ticket = match store
        .begin_file_review(&human, collection, key, metadata)
        .await?
    {
        FileStart::Existing(review) => return Ok(Json(*review)),
        FileStart::Extract(ticket) => ticket,
    };
    let failure = match format.as_str() {
        "odt" | "odp" => {
            "Could not read this OpenDocument file. Check that it opens, then save it as .odt for text or .odp for a presentation and try again."
        }
        _ => {
            "The isolated reader could not extract this file. Check the file, size and installed readers."
        }
    };
    let projection = extract(format, bytes)
        .await
        .map_err(|_| ApiError::BadInput(failure))?;
    Ok(Json(
        store.save_file_review(&human, *ticket, projection).await?,
    ))
}

async fn review(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<FileReview>, ApiError> {
    Ok(Json(
        store
            .file_review(&actor(&store, &headers).await?, id)
            .await?,
    ))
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
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<Approval>,
) -> Result<Json<Publication>, ApiError> {
    let human = actor(&store, &headers).await?;
    Ok(Json(
        store
            .publish_file_review(&human, id, &input.digest, input.accept_partial)
            .await?,
    ))
}

async fn discard(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .discard_file_review(&actor(&store, &headers).await?, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn provenance(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let file = checked_source(&store, &headers, id)
        .await?
        .file
        .ok_or(openemployee_store::Error::NotFound)?;
    Ok(([(header::VARY, POSITION_HEADER)], Json(file)))
}
