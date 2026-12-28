use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, ensure};
use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{Path as RoutePath, Query, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use openemployee_domain::sha256;
use openemployee_store::{ArtifactDelivery, ArtifactRevision, Draft, PublishAudience, Store};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::api::{ApiError, actor};

pub async fn result_file(
    State(store): State<Store>,
    RoutePath((task, id)): RoutePath<(Uuid, Uuid)>,
    headers: HeaderMap,
    method: Method,
) -> Result<Response, ApiError> {
    let human = actor(&store, &headers).await?;
    let view = store.preview_result_file(&human, task, id).await?;
    let digest = view["approval_digest"]
        .as_str()
        .ok_or(openemployee_store::Error::NotFound)?;
    let tag = format!("\"{digest}\"");
    let private = [
        (header::CACHE_CONTROL, "private, no-store"),
        (header::ETAG, &tag),
    ];
    if headers
        .get(header::IF_MATCH)
        .is_some_and(|value| value != tag.as_str())
    {
        return Ok((StatusCode::PRECONDITION_FAILED, private).into_response());
    }
    if method == Method::HEAD {
        return Ok((StatusCode::NO_CONTENT, private).into_response());
    }
    Ok((private, Json(view)).into_response())
}

pub(crate) async fn check_result_bytes(
    store: &Store,
    human: &openemployee_store::Human,
    files: &Artifacts,
    task: Uuid,
    file: &openemployee_store::result_files::Selection,
) -> Result<(), ApiError> {
    let version = store.artifact_for_download(human, file.revision_id).await?;
    if version.audience != "requester" || version.task_id != task || version.sha256 != file.sha256 {
        return Err(openemployee_store::Error::NotFound.into());
    }
    let files = files
        .0
        .as_ref()
        .context("artifact store not configured")
        .map_err(unavailable)?;
    files
        .read(&version.sha256, version.byte_count)
        .await
        .map_err(unavailable)?;
    Ok(())
}

const LIMIT: usize = 16 * 1024 * 1024;
pub(crate) const FILE_GRANT: &str = "x-openemployee-file-grant";
#[derive(Clone)]
pub struct Artifacts(pub Option<Arc<BlobStore>>);

/// In-process text access for a previously authorized immutable revision.
/// No raw bytes, file path or share token is returned to an extension.
#[derive(Clone)]
pub struct DocumentReader(pub(crate) Arc<BlobStore>);

impl DocumentReader {
    pub fn open(root: &Path) -> anyhow::Result<Self> {
        Ok(Self(Arc::new(BlobStore::open(root)?)))
    }

    pub async fn text(&self, store: &Store, access: &ArtifactDelivery) -> anyhow::Result<String> {
        store.recheck_artifact_delivery(access).await?;
        let file = access.revision();
        ensure!(
            !file.label.to_ascii_lowercase().ends_with(".png"),
            "expected a text projection"
        );
        let bytes = self.0.read(&file.sha256, file.byte_count).await?;
        let label = file.label.clone();
        let text = tokio::task::spawn_blocking(move || crate::documents::preview(&label, &bytes))
            .await??;
        store.recheck_artifact_delivery(access).await?;
        Ok(text)
    }

    /// Check that the selected object still matches its original length and
    /// digest after a wait. This neither returns bytes nor authorizes a read.
    pub async fn verify_contents(&self, access: &ArtifactDelivery) -> anyhow::Result<()> {
        let file = access.revision();
        self.0.read(&file.sha256, file.byte_count).await.map(drop)
    }
}

pub struct BlobStore {
    root: PathBuf,
}

impl BlobStore {
    pub fn open(root: &Path) -> anyhow::Result<Self> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(root)?;
        let root = root.canonicalize()?;
        let permissions = root.metadata()?.permissions().mode();
        ensure!(
            permissions & 0o077 == 0,
            "artifact directory must be private"
        );
        Ok(Self { root })
    }

    fn object(&self, hash: &str) -> anyhow::Result<PathBuf> {
        ensure!(
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "invalid stored digest"
        );
        Ok(self.root.join(hash))
    }

    pub(crate) async fn write(&self, bytes: &[u8]) -> anyhow::Result<String> {
        ensure!(!bytes.is_empty() && bytes.len() <= LIMIT, "artifact length");
        let hash = sha256(bytes);
        let path = self.object(&hash)?;
        let stage = self.root.join(format!(".{}.tmp", Uuid::new_v4().simple()));
        let mut file = tokio::fs::OpenOptions::new()
            .create_new(true)
            .mode(0o600)
            .write(true)
            .open(&stage)
            .await?;
        let result = async {
            file.write_all(bytes).await?;
            file.sync_all().await?;
            match tokio::fs::hard_link(&stage, &path).await {
                Ok(()) => (),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    self.read(&hash, bytes.len() as i64).await?;
                }
                Err(error) => return Err(error.into()),
            }
            tokio::fs::File::open(&self.root).await?.sync_all().await?;
            Ok(hash)
        }
        .await;
        let _ = tokio::fs::remove_file(stage).await;
        result
    }

    pub(crate) async fn read(&self, hash: &str, expected: i64) -> anyhow::Result<Vec<u8>> {
        use tokio::io::AsyncReadExt;
        ensure!(expected > 0 && expected <= LIMIT as i64, "artifact length");
        let path = self.object(hash)?;
        let metadata = tokio::fs::symlink_metadata(&path).await?;
        ensure!(
            metadata.is_file() && metadata.len() == expected as u64,
            "artifact length or path changed"
        );
        let file = tokio::fs::File::open(path).await?;
        let mut bytes = Vec::with_capacity(expected as usize);
        file.take(expected as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        ensure!(
            bytes.len() == expected as usize && sha256(&bytes) == hash,
            "artifact integrity check failed"
        );
        Ok(bytes)
    }
}

fn unavailable(_: anyhow::Error) -> ApiError {
    ApiError::Store(openemployee_store::Error::Conflict(
        "artifact storage is unavailable or failed verification",
    ))
}

#[derive(Deserialize)]
pub struct FilePage {
    before: Option<Uuid>,
}

pub async fn list(
    State(store): State<Store>,
    Extension(files): Extension<Artifacts>,
    RoutePath(task): RoutePath<Uuid>,
    headers: HeaderMap,
    Query(page): Query<FilePage>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    let rows = store.task_files(&human, task, page.before).await?;
    let review = files.0.is_some() && store.can_request_document_review(&human, task).await?;
    let next = rows.last().filter(|_| rows.len() == 25).map(|item| item.id);
    Ok(Json(
        serde_json::json!({"items":rows,"next_before":next,"enabled":files.0.is_some(),"can_review_document":review}),
    ))
}

pub async fn request_review(
    State(store): State<Store>,
    Extension(files): Extension<Artifacts>,
    RoutePath(task): RoutePath<Uuid>,
    headers: HeaderMap,
    Json(request): Json<openemployee_store::DocumentRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let human = actor(&store, &headers).await?;
    if files.0.is_none() {
        return Err(ApiError::BadInput("File storage is not configured."));
    }
    let id = store.request_document_review(&human, task, request).await?;
    Ok((StatusCode::ACCEPTED, Json(serde_json::json!({"id":id}))))
}

pub async fn review(
    State(store): State<Store>,
    RoutePath(task): RoutePath<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Option<openemployee_store::DocumentReview>>, ApiError> {
    Ok(Json(
        store
            .document_review(&actor(&store, &headers).await?, task)
            .await?,
    ))
}

pub async fn revoke_review(
    State(store): State<Store>,
    RoutePath((task, review)): RoutePath<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .revoke_document_review(&actor(&store, &headers).await?, task, review)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn upload(
    State(store): State<Store>,
    Extension(files): Extension<Artifacts>,
    headers: HeaderMap,
    Query(draft): Query<Draft>,
    bytes: Bytes,
) -> Result<(StatusCode, Json<ArtifactRevision>), ApiError> {
    let human = actor(&store, &headers).await?;
    let files = files
        .0
        .context("artifact store not configured")
        .map_err(unavailable)?;
    store.can_upload_artifact(&human, &draft).await?;
    if bytes.is_empty() || bytes.len() > LIMIT {
        return Err(ApiError::BadInput("Invalid artifact size."));
    }
    let hash = files.write(&bytes).await.map_err(unavailable)?;
    let version = store
        .save_artifact(&human, draft, &hash, bytes.len() as i64)
        .await?;
    Ok((StatusCode::CREATED, Json(version)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Publish {
    audience: PublishAudience,
    expected_sha256: Option<String>,
}

pub async fn publish(
    State(store): State<Store>,
    Extension(files): Extension<Artifacts>,
    RoutePath(id): RoutePath<Uuid>,
    headers: HeaderMap,
    Json(input): Json<Publish>,
) -> Result<Json<ArtifactRevision>, ApiError> {
    let human = actor(&store, &headers).await?;
    let delivery = store.begin_artifact_download(human, id).await?;
    let selected = delivery.revision();
    if selected.audience != "draft"
        || input
            .expected_sha256
            .as_deref()
            .is_some_and(|hash| hash != selected.sha256)
    {
        return Err(ApiError::Store(openemployee_store::Error::Conflict(
            "select the current private revision before publishing",
        )));
    }
    let files = files
        .0
        .context("artifact store not configured")
        .map_err(unavailable)?;
    files
        .read(&selected.sha256, selected.byte_count)
        .await
        .map_err(unavailable)?;
    let version = store
        .publish_selected_artifact(&delivery, input.audience)
        .await?;
    Ok(Json(version))
}

/// Work Desk rechecks the selected revision after receiving a buffered
/// response and before displaying or saving it. Never return file bytes here.
pub async fn access(
    State(store): State<Store>,
    RoutePath(id): RoutePath<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let selection = store
        .begin_artifact_download(actor(&store, &headers).await?, id)
        .await?;
    let tag = format!("\"{}\"", selection.revision().sha256);
    let grant = selection.grant_tag();
    let status = if headers
        .get(header::IF_MATCH)
        .is_some_and(|value| value != tag.as_str())
        || headers
            .get_all(FILE_GRANT)
            .iter()
            .any(|value| value != grant.as_str())
    {
        StatusCode::PRECONDITION_FAILED
    } else {
        StatusCode::NO_CONTENT
    };
    Ok((
        status,
        [
            (header::CACHE_CONTROL, "private, no-store"),
            (header::ETAG, &tag),
        ],
    )
        .into_response())
}

pub async fn download(
    State(store): State<Store>,
    Extension(files): Extension<Artifacts>,
    RoutePath(id): RoutePath<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let access = store
        .begin_artifact_download(actor(&store, &headers).await?, id)
        .await?;
    serve_blob(store, files, access).await
}

pub(crate) async fn serve_blob(
    store: Store,
    files: Artifacts,
    access: ArtifactDelivery,
) -> Result<Response, ApiError> {
    let version = access.revision();
    let files = files
        .0
        .context("artifact store not configured")
        .map_err(unavailable)?;
    let data = files
        .read(&version.sha256, version.byte_count)
        .await
        .map_err(unavailable)?;
    deliver(store, access, "application/octet-stream", data.into()).await
}

const CHUNK: usize = 128 * 1024;

async fn deliver(
    store: Store,
    access: ArtifactDelivery,
    mime: &'static str,
    mut bytes: Bytes,
) -> Result<Response, ApiError> {
    // Check once after potentially slow I/O or conversion, then also as
    // the client consumes the body. A stalled reader holds no database lock.
    store.recheck_artifact_delivery(&access).await?;
    let grant = access.grant_tag();
    let length = bytes.len();
    let body = Body::from_stream(async_stream::stream! {
        while !bytes.is_empty() {
            if store.recheck_artifact_delivery(&access).await.is_err() {
                yield Err(std::io::Error::other("file delivery interrupted"));
                break;
            }
            yield Ok(bytes.split_to(bytes.len().min(CHUNK)));
        }
    });
    let mut response = (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
            (
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'; frame-ancestors 'none'",
            ),
        ],
        body,
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_LENGTH, length.into());
    response.headers_mut().insert(
        FILE_GRANT,
        header::HeaderValue::from_str(&grant).map_err(|_| openemployee_store::Error::NotFound)?,
    );
    if mime == "application/octet-stream" {
        response.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            header::HeaderValue::from_static("attachment"),
        );
    }
    Ok(response)
}

pub async fn preview(
    State(store): State<Store>,
    Extension(files): Extension<Artifacts>,
    RoutePath(id): RoutePath<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let access = store
        .begin_artifact_download(actor(&store, &headers).await?, id)
        .await?;
    let version = access.revision();
    let files = files
        .0
        .context("artifact store not configured")
        .map_err(unavailable)?;
    let bytes = files
        .read(&version.sha256, version.byte_count)
        .await
        .map_err(unavailable)?;
    if version.label.to_ascii_lowercase().ends_with(".png") {
        let image = tokio::task::spawn_blocking(move || crate::vision::pixels(&bytes))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(ApiError::BadInput(
                "Cannot preview this PNG within the image limits.",
            ))?;
        let payload = serde_json::json!({"image":image}).to_string();
        return deliver(store, access, "application/json", payload.into()).await;
    }
    let label = version.label.clone();
    let excerpt = tokio::task::spawn_blocking(move || crate::documents::preview(&label, &bytes))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(ApiError::BadInput(
            "Preview unavailable for this file. Download the original instead.",
        ))?;
    deliver(store, access, "text/plain; charset=utf-8", excerpt.into()).await
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
pub(crate) mod delivery_tests;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    use axum::{Router, routing::post};
    use openemployee_domain::content::{DetectionMode, SourceRule};
    use openemployee_store::{DocumentRequest, Step, UpdateSources};
    use serde_json::{Value, json};
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn document_review_limits_content_and_rechecks_grants(pool: sqlx::PgPool) {
        let received = Arc::new(Mutex::new(Vec::new()));
        let calls = received.clone();
        let n = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(tokio::sync::Notify::new());
        let signal = release.clone();
        let started = Arc::new(tokio::sync::Notify::new());
        let gate = started.clone();
        let router = Router::new().route(
            "/model",
            post(move |Json(body): Json<Value>| {
                let (calls, n, gate, signal) =
                    (calls.clone(), n.clone(), gate.clone(), signal.clone());
                async move {
                    calls.lock().unwrap().push(body);
                    let index = n.fetch_add(1, Ordering::SeqCst);
                    if index == 1 {
                        gate.notify_one();
                        signal.notified().await;
                    }
                    let action = if index == 2 {
                        json!({"kind":"code","script":"print(1)"})
                    } else {
                        json!({"report":"One invoice is open."})
                    };
                    Json(json!({"choices":[{"message":{"content":action.to_string()}}]}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let (store, admin, seat) =
            crate::workspace::tests::workspace_fixture(pool.clone(), &endpoint, &["document.read"])
                .await;
        let root = std::env::temp_dir().join(format!("oe-review-{}", Uuid::new_v4()));
        let files = BlobStore::open(&root).unwrap();
        let raw = b"item,status\nsecret-code,open\n";
        let hash = files.write(raw).await.unwrap();
        let runtime = crate::execute::Runtime::new(std::time::Duration::from_secs(4))
            .unwrap()
            .with_files(files);
        let employee = store.add_employee(&admin, "Requester").await.unwrap();
        let user = store
            .authenticate(&store.employee_session(&admin, employee.id).await.unwrap())
            .await
            .unwrap();
        store
            .set_requester(&admin, seat, user.id(), true)
            .await
            .unwrap();
        let task = store
            .submit(
                &user,
                seat,
                "Invoice",
                json!({"unrelated":"private task data"}),
                "doc-review",
            )
            .await
            .unwrap();
        let draft = store
            .save_artifact(
                &admin,
                Draft {
                    task: task.id,
                    label: "private-name.csv".into(),
                    prior: None,
                    days: 1,
                },
                &hash,
                raw.len() as i64,
            )
            .await
            .unwrap();
        let request = |revision| DocumentRequest {
            specialist_id: None,
            revision,
            revision_id: draft.id,
            question: "Count the open invoices".into(),
            minutes: 5,
        };
        assert!(
            store
                .request_document_review(&user, task.id, request(1))
                .await
                .is_err()
        );
        let rules = |mode, revision| UpdateSources {
            expected_revision: revision,
            rules: vec![SourceRule {
                id: "sensitive".into(),
                source: "artifact.document".into(),
                literal: "secret-code".into(),
                mode,
            }],
        };
        store
            .set_source_rules(&admin, seat, rules(DetectionMode::Redact, 0))
            .await
            .unwrap();
        store
            .request_document_review(&admin, task.id, request(1))
            .await
            .unwrap();
        assert!(
            store
                .request_document_review(&admin, task.id, request(1))
                .await
                .is_err()
        );
        assert_eq!(
            runtime.step(&store, None).await.unwrap(),
            Step::Held { task_id: task.id }
        );
        let review = store
            .document_review(&admin, task.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(review.report.as_deref(), Some("One invoice is open."));
        assert!(store.document_review(&user, task.id).await.is_err());
        let prompt = received.lock().unwrap()[0].to_string();
        assert!(prompt.contains("[redacted]") && prompt.contains(&hash));
        assert!(
            !prompt.contains("private task data")
                && !prompt.contains("secret-code")
                && !prompt.contains("private-name")
        );
        assert_eq!(
            store.detail(&user, task.id).await.unwrap().shared_result,
            None
        );
        let review = store
            .request_document_review(&admin, task.id, request(2))
            .await
            .unwrap();
        let worker = runtime.clone();
        let live = store.clone();
        let active = tokio::spawn(async move { worker.step(&live, None).await });
        tokio::time::timeout(std::time::Duration::from_secs(3), started.notified())
            .await
            .unwrap();
        store
            .revoke_document_review(&admin, task.id, review)
            .await
            .unwrap();
        release.notify_one();
        assert!(active.await.unwrap().is_err());
        assert!(
            store
                .document_review(&admin, task.id)
                .await
                .unwrap()
                .is_none()
        );
        store
            .request_document_review(&admin, task.id, request(4))
            .await
            .unwrap();
        runtime.step(&store, None).await.unwrap();
        assert!(
            store
                .document_review(&admin, task.id)
                .await
                .unwrap()
                .unwrap()
                .report
                .is_none()
        );
        store
            .set_source_rules(&admin, seat, rules(DetectionMode::Block, 1))
            .await
            .unwrap();
        store
            .request_document_review(&admin, task.id, request(5))
            .await
            .unwrap();
        runtime.step(&store, None).await.unwrap();
        store
            .set_source_rules(&admin, seat, rules(DetectionMode::ReportOnly, 2))
            .await
            .unwrap();
        sqlx::query("UPDATE model_profiles SET profile=jsonb_set(profile,'{data}',$1)")
            .bind(json!({"scope":"sources","names":["human.request"]}))
            .execute(&pool)
            .await
            .unwrap();
        store
            .request_document_review(&admin, task.id, request(6))
            .await
            .unwrap();
        runtime.step(&store, None).await.unwrap();
        assert_eq!(received.lock().unwrap().len(), 3);
        sqlx::query(
            "UPDATE document_reviews SET expires_at=clock_timestamp() WHERE revoked_at IS NULL",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            store
                .document_review(&admin, task.id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(store.claim_live().await.unwrap().is_none());
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM document_reviews WHERE report IS NOT NULL OR question<>''"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM attempts")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        server.abort();
        tokio::fs::remove_dir_all(root).await.unwrap();
    }
    #[tokio::test]
    async fn content_addressed_blobs_are_immutable_and_corruption_is_detected() {
        let root = std::env::temp_dir().join(format!("openemployee-blobs-{}", Uuid::new_v4()));
        let files = BlobStore::open(&root).unwrap();
        let bytes = b"immutable fixture";
        let (one, two) = tokio::join!(files.write(bytes), files.write(bytes));
        let one = one.unwrap();
        assert_eq!(one, two.unwrap());
        assert_eq!(files.read(&one, bytes.len() as i64).await.unwrap(), bytes);
        assert!(files.read("../credential", 16).await.is_err());
        tokio::fs::write(root.join(&one), b"corrupted fixture")
            .await
            .unwrap();
        assert!(files.read(&one, bytes.len() as i64).await.is_err());
        tokio::fs::remove_dir_all(root).await.unwrap();
    }
}
