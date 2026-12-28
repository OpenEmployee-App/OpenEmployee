use std::time::Duration;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::{delete, get, post},
};
use openemployee_store::{
    PACKAGE_BYTES, Package, PackageRequest, PackageSource, PackageSourceConfig, Store,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::{ApiError, actor};

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

pub(crate) fn routes() -> Router<Store> {
    Router::new()
        .route("/api/v1/package-workspaces", get(workspaces))
        .nest(
            "/api/v1/workspaces/{seat}",
            Router::new()
                .route("/package-sources", get(sources).post(add_source))
                .route("/package-sources/{source}", delete(remove_source))
                .route("/packages", get(list).post(stage))
                .route("/packages/{id}", get(content))
                .route("/packages/{id}/review", post(review)),
        )
}

async fn workspaces(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Vec<openemployee_store::PackageWorkspace>>, ApiError> {
    Ok(Json(
        store
            .package_workspaces(&actor(&store, &headers).await?)
            .await?,
    ))
}

async fn sources(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Vec<PackageSource>>, ApiError> {
    Ok(Json(
        store
            .package_sources(&actor(&store, &headers).await?, seat)
            .await?,
    ))
}

async fn add_source(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<PackageSourceConfig>,
) -> Result<Json<PackageSource>, ApiError> {
    Ok(Json(
        store
            .add_package_source(&actor(&store, &headers).await?, seat, input)
            .await?,
    ))
}

async fn remove_source(
    State(store): State<Store>,
    Path((seat, source)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .remove_package_source(&actor(&store, &headers).await?, seat, source)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Vec<Package>>, ApiError> {
    Ok(Json(
        store
            .packages(&actor(&store, &headers).await?, seat)
            .await?,
    ))
}

async fn stage(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<PackageRequest>,
) -> Result<Json<Package>, ApiError> {
    let human = actor(&store, &headers).await?;
    let url = store.package_url(&human, seat, &input).await?;
    let failed =
        |_| ApiError::BadInput("Could not retrieve the package from its registered source.");
    let mut response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(failed)?
        .get(url)
        .send()
        .await
        .map_err(failed)?;
    if response.status() != StatusCode::OK {
        return Err(ApiError::BadInput(
            "Package source did not return the requested file.",
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        if bytes.len() + chunk.len() > PACKAGE_BYTES {
            return Err(ApiError::BadInput("Package exceeds the size limit."));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Json(
        store.stage_package(&human, seat, &input, &bytes).await?,
    ))
}

async fn content(
    State(store): State<Store>,
    Path((seat, id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let bytes = store
        .package_content(&actor(&store, &headers).await?, seat, id)
        .await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=package.py.txt",
            ),
        ],
        bytes,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    sha256: String,
    approve: bool,
}

async fn review(
    State(store): State<Store>,
    Path((seat, id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(input): Json<Review>,
) -> Result<StatusCode, ApiError> {
    store
        .review_package(
            &actor(&store, &headers).await?,
            seat,
            id,
            &input.sha256,
            input.approve,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
