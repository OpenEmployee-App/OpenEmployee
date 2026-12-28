use super::*;
use axum::http::Method;
use openemployee_store::Capture;

const PRIVATE: [(header::HeaderName, &str); 1] = [(header::CACHE_CONTROL, "no-store")];

pub(super) async fn status(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let active = store
        .active_capture(&actor(&store, &headers).await?, seat)
        .await?;
    Ok((PRIVATE, Json(json!({"active":active}))).into_response())
}

pub(super) async fn start(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<Capture>,
) -> Result<Response, ApiError> {
    let human = actor(&store, &headers).await?;
    let only_if_idle = headers.contains_key(header::IF_NONE_MATCH);
    if headers.contains_key(header::IF_MATCH)
        || only_if_idle
            && (headers.get_all(header::IF_NONE_MATCH).iter().count() != 1
                || headers[header::IF_NONE_MATCH] != "*")
    {
        return Err(ApiError::BadInput(
            "Use If-None-Match: * to start only when idle.",
        ));
    }
    match store
        .create_capture(&human, seat, body, only_if_idle)
        .await?
    {
        Some(window) => Ok((StatusCode::CREATED, PRIVATE, Json(window)).into_response()),
        None => Ok((StatusCode::PRECONDITION_FAILED, PRIVATE).into_response()),
    }
}

pub(super) async fn stop(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let human = actor(&store, &headers).await?;
    let invalid = ApiError::BadInput("Use a single quoted capture ID to stop that window.");
    if headers.contains_key(header::IF_NONE_MATCH)
        || headers.get_all(header::IF_MATCH).iter().count() > 1
    {
        return Err(invalid);
    }
    let expected = match headers.get(header::IF_MATCH) {
        None => None,
        Some(value) => Some(
            value
                .to_str()
                .ok()
                .and_then(|v| v.strip_prefix('"')?.strip_suffix('"'))
                .and_then(|v| Uuid::parse_str(v).ok())
                .ok_or(invalid)?,
        ),
    };
    let status = if store.stop_selected_capture(&human, seat, expected).await? {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::PRECONDITION_FAILED
    };
    Ok((status, PRIVATE).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    seat: Option<Uuid>,
}

pub(super) async fn export(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    method: Method,
    headers: HeaderMap,
    Query(selection): Query<Selection>,
) -> Result<Response, ApiError> {
    let human = actor(&store, &headers).await?;
    if method == Method::HEAD {
        let current = store.diagnostic_tag(&human, task, selection.seat).await?;
        let status = if headers
            .get(header::IF_MATCH)
            .is_some_and(|tag| tag == current.as_str())
        {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::PRECONDITION_FAILED
        };
        return Ok((status, PRIVATE).into_response());
    }
    let (events, tag) = store
        .export_diagnostics(&human, task, selection.seat)
        .await?;
    Ok((
        PRIVATE,
        [(header::ETAG, tag)],
        [(
            header::CONTENT_DISPOSITION,
            "attachment; filename=run-diagnostics.json",
        )],
        Json(json!({"task_id":task,"events":events})),
    )
        .into_response())
}
