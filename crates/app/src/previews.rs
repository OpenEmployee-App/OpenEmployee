use std::{sync::Arc, time::Duration};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use openemployee_store::{PreviewService, Store, checked_endpoint};
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use crate::api::{ApiError, actor};

mod progress;

const COOKIE: &str = "__Host-oe-preview";
const LIMIT: usize = 2 * 1024 * 1024;
const MAX_ACTIVE: usize = 32;
const DEADLINE: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(3);
const RECHECK: Duration = Duration::from_secs(1);

fn authority(headers: &HeaderMap) -> Option<String> {
    let host = headers
        .get(header::HOST)?
        .to_str()
        .ok()?
        .parse::<axum::http::uri::Authority>()
        .ok()?;
    if host.as_str().contains('@') {
        return None;
    }
    Some(host.as_str().to_ascii_lowercase())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageAfter {
    after: Option<Uuid>,
}

pub async fn directory(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Query(page): Query<PageAfter>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = actor(&store, &headers).await?;
    let result = store.preview_directory(&admin, seat, page.after).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewerSearch {
    q: String,
}

pub async fn candidates(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Query(search): Query<ViewerSearch>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = actor(&store, &headers).await?;
    let result = store.preview_candidates(&admin, seat, &search.q).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

pub async fn register(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(input): Json<PreviewService>,
) -> Result<impl IntoResponse, ApiError> {
    let id = store
        .add_preview_service(&actor(&store, &headers).await?, input)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({"id":id}))))
}

pub async fn launch(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let name =
        authority(&headers).ok_or(ApiError::BadInput("Preview requires the console host."))?;
    let view = store
        .launch_preview(&actor(&store, &headers).await?, id, &name)
        .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(view)))
}

pub async fn budget(
    State(store): State<Store>,
    Path(service): Path<Uuid>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let view = store
        .preview_budget(&actor(&store, &headers).await?, service)
        .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(view)))
}

pub async fn remove_viewer(
    State(store): State<Store>,
    Path((service, viewer)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .remove_preview_viewer(&actor(&store, &headers).await?, service, viewer)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn revoke(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .revoke_preview(&actor(&store, &headers).await?, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Clone)]
struct Gateway {
    store: Store,
    client: reqwest::Client,
    slots: Arc<Semaphore>,
    progress: Arc<progress::Progress>,
}

// Retain the slot while the HTTP transport still owns the buffered bytes.
struct Page {
    content: Vec<u8>,
    _slot: OwnedSemaphorePermit,
}

impl AsRef<[u8]> for Page {
    fn as_ref(&self) -> &[u8] {
        &self.content
    }
}

pub fn router(store: Store, progress: Vec<Uuid>) -> anyhow::Result<Router> {
    bounded_router(store, MAX_ACTIVE, progress)
}

fn bounded_router(store: Store, capacity: usize, services: Vec<Uuid>) -> anyhow::Result<Router> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(IDLE)
        .read_timeout(IDLE)
        .timeout(DEADLINE)
        .build()?;
    let state = Gateway {
        store,
        client,
        slots: Arc::new(Semaphore::new(capacity)),
        progress: Arc::new(progress::Progress::new(services)),
    };
    Ok(Router::new()
        .route("/_openemployee/access/{token}", get(activate))
        .fallback(render)
        .layer(axum::middleware::map_response(
            |mut response: Response| async move {
                response
                    .headers_mut()
                    .entry(header::CACHE_CONTROL)
                    .or_insert(HeaderValue::from_static("no-store"));
                response
            },
        ))
        .with_state(state))
}

async fn activate(
    State(state): State<Gateway>,
    headers: HeaderMap,
    method: Method,
    Path(token): Path<String>,
) -> Result<Response, StatusCode> {
    if method != Method::GET || headers.contains_key(header::UPGRADE) {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    let host = authority(&headers).ok_or(StatusCode::NOT_FOUND)?;
    let cookie = state
        .store
        .activate_preview(&host, &token)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    let cookie = HeaderValue::from_str(&format!(
        "{COOKIE}={cookie}; Path=/; Max-Age=3600; HttpOnly; Secure; SameSite=Strict"
    ))
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let mut response = Redirect::to("/").into_response();
    response.headers_mut().insert(header::SET_COOKIE, cookie);
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|s| s.trim().split_once('='))
        .find_map(|(k, v)| (k == COOKIE).then_some(v))
}

fn destination(base: &str, uri: &Uri) -> Option<reqwest::Url> {
    let path = uri.path();
    if path.len() > 2048 || uri.query().is_some_and(|q| q.len() > 2048) {
        return None;
    }
    let mut url = checked_endpoint(base).ok()?;
    let mut segments = url.path_segments_mut().ok()?;
    segments.pop_if_empty();
    if path != "/" {
        for segment in path.strip_prefix('/')?.split('/') {
            let decoded = percent_encoding::percent_decode_str(segment)
                .decode_utf8()
                .ok()?;
            if decoded.is_empty()
                || matches!(decoded.as_ref(), "." | "..")
                || !decoded
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(&b))
            {
                return None;
            }
            segments.push(&decoded);
        }
    }
    drop(segments);
    url.set_query(uri.query());
    Some(url)
}

fn safe_type(content: &str) -> Option<&'static str> {
    match content.split(';').next()?.trim() {
        "text/html" => Some("text/html; charset=utf-8"),
        "text/plain" => Some("text/plain; charset=utf-8"),
        "text/css" => Some("text/css; charset=utf-8"),
        "image/png" => Some("image/png"),
        "image/jpeg" => Some("image/jpeg"),
        "image/gif" => Some("image/gif"),
        "image/webp" => Some("image/webp"),
        _ => None,
    }
}

async fn render(
    State(state): State<Gateway>,
    headers: HeaderMap,
    method: Method,
    uri: Uri,
) -> Result<Response, StatusCode> {
    if !matches!(method, Method::GET | Method::HEAD) || headers.contains_key(header::UPGRADE) {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    let auth = authority(&headers).ok_or(StatusCode::NOT_FOUND)?;
    let cookie = cookie(&headers).ok_or(StatusCode::NOT_FOUND)?;
    let slot = state
        .slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let deadline = tokio::time::Instant::now() + DEADLINE;
    let response = tokio::time::timeout_at(
        deadline,
        serve_page(&state, &auth, cookie, method, uri, &headers, slot),
    )
    .await
    .map_err(|_| StatusCode::GATEWAY_TIMEOUT)??;
    if tokio::time::Instant::now() >= deadline {
        return Err(StatusCode::GATEWAY_TIMEOUT);
    }
    Ok(response)
}

async fn serve_page(
    state: &Gateway,
    auth: &str,
    cookie: &str,
    method: Method,
    uri: Uri,
    headers: &HeaderMap,
    slot: OwnedSemaphorePermit,
) -> Result<Response, StatusCode> {
    let current = state
        .store
        .preview_access(auth, cookie)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    let progress = state.progress.services.contains(&current.service_id);
    if progress && uri.path() == "/" && uri.query().is_none() {
        return Ok(progress::reader(&current.label));
    }
    if progress {
        progress::request(&current, &method, &uri, headers)?;
    } else if uri.path() == progress::PATH {
        return Err(StatusCode::NOT_FOUND);
    }
    if current.workspace_state != "running" {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::RETRY_AFTER, "2"),
            ],
            "The workspace is starting. Refresh in a moment.",
        )
            .into_response());
    }
    if progress {
        return progress::serve(state, auth, cookie, current, slot).await;
    }
    let endpoint = destination(&current.endpoint, &uri).ok_or(StatusCode::NOT_FOUND)?;
    // Keep the fetch in this request's future. A disconnect or withdrawn
    // permission drops the outstanding request; no partial body is forwarded.
    let check = || async {
        let access = state
            .store
            .preview_access(auth, cookie)
            .await
            .map_err(|_| StatusCode::NOT_FOUND)?;
        if access != current {
            return Err(StatusCode::NOT_FOUND);
        }
        Ok(())
    };
    let response = fetch(&state.client, method, endpoint);
    tokio::pin!(response);
    let (kind, content) = loop {
        tokio::select! {
            result = &mut response => break result?,
            () = tokio::time::sleep(RECHECK) => check().await?,
        }
    };
    check().await?;
    Ok(([(header::CONTENT_TYPE,kind),(header::CACHE_CONTROL,"private, no-store"),(header::X_CONTENT_TYPE_OPTIONS,"nosniff"),
        (header::REFERRER_POLICY,"no-referrer"),(header::CONTENT_SECURITY_POLICY,
          "sandbox allow-same-origin; default-src 'none'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; frame-ancestors 'none'; form-action 'none'; base-uri 'none'")],
        Bytes::from_owner(Page { content, _slot:slot })).into_response())
}

fn upstream_error(error: reqwest::Error) -> StatusCode {
    if error.is_timeout() {
        StatusCode::GATEWAY_TIMEOUT
    } else {
        StatusCode::BAD_GATEWAY
    }
}

async fn fetch(
    client: &reqwest::Client,
    method: Method,
    endpoint: reqwest::Url,
) -> Result<(&'static str, Vec<u8>), StatusCode> {
    // Build a fresh request. The preview server never sees the gateway or console session.
    let mut upstream = client
        .request(method, endpoint)
        .header(header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(upstream_error)?;
    validate_response(&upstream, LIMIT)?;
    let kind = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(safe_type)
        .ok_or(StatusCode::UNSUPPORTED_MEDIA_TYPE)?;
    let mut content = Vec::new();
    while let Some(part) = upstream.chunk().await.map_err(upstream_error)? {
        if part.len() > LIMIT - content.len() {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        content.extend_from_slice(&part);
    }
    if kind.starts_with("text/") && std::str::from_utf8(&content).is_err() {
        return Err(StatusCode::BAD_GATEWAY);
    }
    Ok((kind, content))
}

fn validate_response(upstream: &reqwest::Response, limit: usize) -> Result<(), StatusCode> {
    let headers = upstream.headers();
    if upstream.status() != StatusCode::OK
        || headers.contains_key(header::CONTENT_RANGE)
        || headers.contains_key(header::UPGRADE)
        || headers.get_all(header::CONTENT_TYPE).iter().count() > 1
    {
        return Err(StatusCode::BAD_GATEWAY);
    }
    if headers
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .any(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"))
    {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    if let Some(declared) = headers.get(header::CONTENT_LENGTH) {
        let size = declared
            .to_str()
            .ok()
            .and_then(|n| n.parse::<u64>().ok())
            .ok_or(StatusCode::BAD_GATEWAY)?;
        if size > limit as u64 {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
    }
    Ok(())
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-platform"),
    any(
        not(feature = "ci-test-rest-knowledge"),
        feature = "ci-test-rest-workflows"
    )
))]
mod bounds;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-platform"),
    any(
        not(feature = "ci-test-rest-knowledge"),
        feature = "ci-test-rest-workflows"
    )
))]
mod tests {
    use super::*;
    use openemployee_store::{VmAction, WorkspaceProvider};
    use std::collections::BTreeSet;

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn named_preview_wakes_workspace_and_strips_gateway_credentials(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let person = store.add_employee(&admin, "Unlisted viewer").await.unwrap();
        let other = store
            .authenticate(&store.employee_session(&admin, person.id).await.unwrap())
            .await
            .unwrap();
        let seat = fixture.seats[0];
        store
            .configure_workspace_host("preview-fixture", WorkspaceProvider::Simulated, 1, 0)
            .await
            .unwrap();
        let backend = Router::new().route(
            "/app",
            get(|headers: HeaderMap| async move {
                assert!(headers.get(header::COOKIE).is_none());
                assert!(headers.get(header::AUTHORIZATION).is_none());
                (
                    [
                        (header::CONTENT_TYPE, "text/html"),
                        (header::SET_COOKIE, "hidden=upstream"),
                    ],
                    "<p>Private synthetic preview</p>",
                )
            }),
        );
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/app", upstream.local_addr().unwrap());
        let outbound = tokio::spawn(async move {
            axum::serve(upstream, backend).await.unwrap();
        });
        let config = PreviewService {
            seat,
            host: "preview-fixture".into(),
            label: "Preview".into(),
            endpoint,
            preview_origin: "https://preview.example.test".into(),
            console_origin: "https://console.example.test".into(),
            max_seconds: 60,
            daily_viewer_seconds: None,
            viewers: BTreeSet::from([admin.id()]),
        };
        let id = store.add_preview_service(&admin, config).await.unwrap();
        assert!(
            store
                .launch_preview(&other, id, "console.example.test")
                .await
                .is_err()
        );
        assert!(
            store
                .launch_preview(&admin, id, "preview.example.test")
                .await
                .is_err()
        );
        let launch = store
            .launch_preview(&admin, id, "console.example.test")
            .await
            .unwrap();
        let entry = launch.url.split('/').next_back().unwrap();
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local = format!("http://{}", server.local_addr().unwrap());
        let app = router(store.clone(), vec![]).unwrap();
        let running = tokio::spawn(async move {
            axum::serve(server, app).await.unwrap();
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let enter = |host: &str| {
            client
                .get(format!("{local}/_openemployee/access/{entry}"))
                .header(header::HOST, host)
        };
        assert_eq!(
            enter("foreign.example.test").send().await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        let accepted = enter("preview.example.test").send().await.unwrap();
        assert_eq!(accepted.status(), StatusCode::SEE_OTHER);
        let session = accepted.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        assert_eq!(
            enter("preview.example.test").send().await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        let read = || {
            client
                .get(format!("{local}/"))
                .header(header::HOST, "preview.example.test")
                .header(header::COOKIE, &session)
                .bearer_auth("fixture-console-credential")
        };
        assert_eq!(
            read().send().await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        let mut controller = store
            .workspace_controller("preview-fixture", WorkspaceProvider::Simulated)
            .await
            .unwrap();
        let boot = controller.next().await.unwrap().unwrap();
        assert_eq!(boot.action, VmAction::Start);
        controller.finish(&boot, true).await.unwrap();
        let preview = read().send().await.unwrap();
        assert_eq!(preview.status(), StatusCode::OK);
        assert!(preview.headers().get(header::SET_COOKIE).is_none());
        assert_eq!(
            preview.text().await.unwrap(),
            "<p>Private synthetic preview</p>"
        );
        assert!(
            controller.next().await.unwrap().is_none(),
            "viewer keeps idle compute warm"
        );
        store.revoke_preview(&admin, id).await.unwrap();
        assert_eq!(read().send().await.unwrap().status(), StatusCode::NOT_FOUND);
        // The warm deadline is zero for this fixture.
        controller.next().await.unwrap();
        let stop = controller.next().await.unwrap().unwrap();
        assert_eq!(stop.action, VmAction::Stop);
        running.abort();
        outbound.abort();
    }
}
