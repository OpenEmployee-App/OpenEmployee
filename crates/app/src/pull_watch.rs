//! Human administration and a separate authenticated GitHub webhook.
use crate::api::{ApiError, CredentialKey, actor};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::{get, post},
};
use openemployee_store::{Store, pull_watch::Configure};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

pub(crate) fn routes() -> Router<Store> {
    Router::new()
        .route("/api/v1/pull-watches", get(list).post(create))
        .route("/api/v1/pull-watches/{id}", get(detail).delete(revoke))
        .route("/api/v1/pull-watches/{id}/backfill", post(backfill))
        .route(
            "/api/v1/ingress/github/pulls/{id}",
            post(webhook).layer(DefaultBodyLimit::max(2 * 1024 * 1024)),
        )
        .layer(axum::middleware::map_response(
            |mut response: Response| async move {
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                );
                response
            },
        ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    before: Option<i32>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Version {
    revision: i64,
}

async fn list(State(store): State<Store>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store.pull_watches(&actor(&store, &headers).await?).await?,
    ))
}
async fn detail(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .pull_reviews(&actor(&store, &headers).await?, id, page.before)
            .await?,
    ))
}
async fn revoke(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(v): Query<Version>,
) -> Result<StatusCode, ApiError> {
    store
        .revoke_pull_watch(&actor(&store, &headers).await?, id, v.revision)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
fn field<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, ApiError> {
    let mut values = headers.get_all(name).iter();
    let one = values
        .next()
        .and_then(|v| v.to_str().ok())
        .ok_or(ApiError::BadInput("Missing required header."))?;
    if values.next().is_some() {
        return Err(ApiError::BadInput("Repeated header."));
    }
    Ok(one)
}
async fn create(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    headers: HeaderMap,
    Json(input): Json<Configure>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let operator = actor(&store, &headers).await?;
    let request = field(&headers, "idempotency-key")?;
    let key = key
        .0
        .as_deref()
        .ok_or(ApiError::BadInput("Credential key unavailable."))?;
    let (watch, created) = store
        .configure_pull_watch(&operator, input, request, key)
        .await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(watch),
    ))
}
async fn webhook(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    raw: Bytes,
) -> Result<StatusCode, ApiError> {
    let signature = field(&headers, "x-hub-signature-256")?
        .strip_prefix("sha256=")
        .filter(|digest| digest.len() == 64)
        .and_then(|digest| hex::decode(digest).ok())
        .ok_or(ApiError::Unauthenticated)?;
    let kind = field(&headers, "x-github-event")?;
    let delivery = field(&headers, "x-github-delivery")?
        .parse()
        .map_err(|_| ApiError::BadInput("Invalid delivery ID."))?;
    let key = key.0.as_deref().ok_or(ApiError::Unauthenticated)?;
    let new = store
        .notice_pull_watch(id, delivery, kind, &signature, &raw, key)
        .await?;
    Ok(if new {
        StatusCode::ACCEPTED
    } else {
        StatusCode::NO_CONTENT
    })
}

async fn backfill(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(page): Json<openemployee_store::pull_watch::Page>,
) -> Result<Json<Value>, ApiError> {
    use openemployee_store::{Error, pull_watch::Backfill};
    let operator = actor(&store, &headers).await?;
    let request = field(&headers, "idempotency-key")?;
    let access = match store
        .start_pull_backfill(&operator, id, &page, request)
        .await?
    {
        Backfill::Saved(result) => return Ok(Json(result)),
        Backfill::Read(access) => access,
    };
    let token = access.credential(key.0.as_deref())?.ok_or(Error::Denied)?;
    let mut url = openemployee_store::checked_endpoint(&access.endpoint)?;
    url.path_segments_mut()
        .map_err(|_| Error::Denied)?
        .pop_if_empty()
        .push("pulls");
    url.query_pairs_mut()
        .append_pair("state", "open")
        .append_pair("sort", "created")
        .append_pair("direction", "asc")
        .append_pair("per_page", "50")
        .append_pair("page", &page.page.to_string());
    let unavailable = || Error::Conflict("GitHub pull list unavailable");
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(std::time::Duration::from_secs(20))
        .user_agent(concat!("OpenEmployee/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| unavailable())?;
    let response = client
        .get(url)
        .bearer_auth(token.as_str())
        .header("accept", "application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .send()
        .await
        .map_err(|_| unavailable())?;
    if response.status() != StatusCode::OK {
        return Err(unavailable().into());
    }
    let payload = crate::execute::bounded_json(response, 8 * 1024 * 1024, Some(token.as_str()))
        .await
        .ok_or_else(unavailable)?;
    Ok(Json(
        store
            .finish_pull_backfill(&operator, id, &page, request, &payload)
            .await?,
    ))
}
