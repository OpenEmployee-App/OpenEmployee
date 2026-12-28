use crate::api::{ApiError, CredentialKey, actor};
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::{get, post},
};
use openemployee_store::{
    Error, Keyring, Store, checked_endpoint,
    hooks::{Register, Request, Response as Receipt},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

pub(crate) fn routes() -> Router<Store> {
    let routes = Router::new()
        .route("/", get(list).post(register))
        .route("/{hook}/activate", post(activate))
        .route("/{hook}/pause", post(pause))
        .route("/{hook}/revoke", post(revoke))
        .route("/{hook}/deliveries", get(deliveries))
        .route("/{hook}/deliveries/{delivery}/retry", post(retry))
        .layer(axum::middleware::map_response(
            |mut response: Response| async move {
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                );
                response
            },
        ));
    Router::new().nest("/api/v1/hooks", routes)
}

pub(crate) struct Delivery(reqwest::Client);

impl Delivery {
    pub(crate) fn new() -> Result<Self, Error> {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(12))
            .connect_timeout(Duration::from_secs(4))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map(Self)
            .map_err(|_| Error::Conflict("hook transport unavailable"))
    }

    async fn post(&self, request: &Request) -> Result<Receipt, Error> {
        let result = self
            .0
            .post(checked_endpoint(&request.endpoint)?)
            .header(header::CONTENT_TYPE, "application/json")
            .header("idempotency-key", request.delivery.to_string())
            .header("x-openemployee-attempt", request.attempt.to_string())
            .header("x-openemployee-time", request.timestamp.to_string())
            .header("x-openemployee-signature", &request.signature)
            .body(request.body.clone())
            .send()
            .await;
        let Ok(reply) = result else {
            return Ok(Receipt {
                status: None,
                receipt: None,
            });
        };
        let mut values = reply.headers().get_all("x-openemployee-receipt").iter();
        let receipt = values
            .next()
            .filter(|h| h.as_bytes().len() == 128)
            .and_then(|h| h.to_str().ok())
            .filter(|_| values.next().is_none())
            .map(str::to_owned);
        Ok(Receipt {
            status: Some(reply.status().as_u16() as i16),
            receipt,
        })
    }

    pub(crate) async fn step(&self, store: &Store, key: &Keyring) -> Result<bool, Error> {
        let Some(item) = store.next_hook_delivery(key).await? else {
            return Ok(false);
        };
        if !store.hook_dispatch_current(&item).await? {
            return Ok(false);
        }
        let reply = self.post(&item.request).await?;
        store.finish_hook_delivery(item, reply).await?;
        Ok(true)
    }
}

async fn list(State(store): State<Store>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    Ok(Json(store.hooks(&actor(&store, &headers).await?).await?))
}

async fn register(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<Register>,
) -> Result<Json<Value>, ApiError> {
    let signed = actor(&store, &headers).await?;
    let id = store
        .register_hook(
            &signed,
            input,
            key.0
                .as_deref()
                .ok_or(Error::Conflict("hook signing key unavailable"))?,
        )
        .await?;
    Ok(Json(json!({"id":id})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    expected_revision: i64,
}

async fn activate(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<Revision>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    let check = store
        .hook_challenge(
            &who,
            id,
            input.expected_revision,
            key.0
                .as_deref()
                .ok_or(Error::Conflict("hook signing key unavailable"))?,
        )
        .await?;
    let result = Delivery::new()?.post(&check.request).await?;
    let current = actor(&store, &headers).await?;
    let revision = store.activate_hook(&current, check, result).await?;
    Ok(Json(json!({"revision":revision})))
}

async fn pause(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Revision>,
) -> Result<Json<Value>, ApiError> {
    let revision = store
        .suspend_hook(
            &actor(&store, &headers).await?,
            id,
            input.expected_revision,
            false,
        )
        .await?;
    Ok(Json(json!({"revision":revision})))
}

async fn revoke(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Revision>,
) -> Result<Json<Value>, ApiError> {
    let revision = store
        .suspend_hook(
            &actor(&store, &headers).await?,
            id,
            input.expected_revision,
            true,
        )
        .await?;
    Ok(Json(json!({"revision":revision})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    before: Option<Uuid>,
}

async fn deliveries(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(page): Query<Cursor>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .hook_deliveries(&actor(&store, &headers).await?, id, page.before)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Retry {
    expected_revision: i64,
    expected_attempts: i32,
}

async fn retry(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((id, delivery)): Path<(Uuid, Uuid)>,
    Json(input): Json<Retry>,
) -> Result<StatusCode, ApiError> {
    store
        .retry_hook_delivery(
            &actor(&store, &headers).await?,
            id,
            delivery,
            input.expected_revision,
            input.expected_attempts,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;
