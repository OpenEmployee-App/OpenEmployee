use super::*;
use crate::api::CredentialKey;
use axum::{Extension, body::Bytes, extract::DefaultBodyLimit};
use openemployee_store::{
    Error,
    knowledge_notifications::{Registration, SignedNotice, Status},
};

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route(
            "/sources/{id}/notifications",
            get(status).put(register).delete(disable),
        )
        .route("/sources/{id}/notifications/{subscription}", post(deliver))
        .layer(DefaultBodyLimit::max(8192))
}

async fn status(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Status>, ApiError> {
    Ok(Json(
        store
            .source_notifications(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

async fn register(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<Registration>,
) -> Result<Json<Status>, ApiError> {
    let human = actor(&store, &headers).await?;
    let key = key
        .0
        .as_deref()
        .ok_or(ApiError::BadInput("The credential key is unavailable."))?;
    Ok(Json(
        store
            .register_source_notifications(&human, id, input, key)
            .await?,
    ))
}

async fn disable(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Query(input): Query<Revision>,
) -> Result<StatusCode, ApiError> {
    store
        .disable_source_notifications(&actor(&store, &headers).await?, id, input.revision)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn one<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, ApiError> {
    let mut values = headers.get_all(name).iter();
    let value = values
        .next()
        .and_then(|v| v.to_str().ok())
        .ok_or(ApiError::Unauthenticated)?;
    if values.next().is_some() {
        return Err(ApiError::Unauthenticated);
    }
    Ok(value)
}

async fn deliver(
    State(store): State<Store>,
    Path((id, subscription)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let raw = one(&headers, "x-openemployee-timestamp")?;
    let timestamp = raw.parse::<i64>().map_err(|_| ApiError::Unauthenticated)?;
    let tag = one(&headers, "x-openemployee-signature")?;
    let mut signature = [0u8; 32];
    if timestamp.to_string() != raw || hex::decode_to_slice(tag, &mut signature).is_err() {
        return Err(ApiError::Unauthenticated);
    }
    let key = key.0.as_deref().ok_or(ApiError::Unauthenticated)?;
    store
        .notify_source(
            id,
            SignedNotice {
                subscription,
                timestamp,
                signature: &signature,
                body: &body,
            },
            key,
        )
        .await
        .map_err(|err| match err {
            Error::Denied => ApiError::Unauthenticated,
            other => other.into(),
        })?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod tests;
