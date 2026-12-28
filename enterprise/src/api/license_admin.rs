//! Administrative web decisions, including local recovery before activation.
//! A valid session, not an active paid feature, authorizes this surface.
use super::{
    Official, Operator, check_session, error, lock_decision, lock_human_session, private_json,
    reports::Tx,
};
use crate::{
    entitlement::Invalid,
    licenses::{Error, SeatCoverage},
};
use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
};
use serde::Deserialize;
use sqlx::Acquire;

pub(super) fn routes() -> Router<Official> {
    Router::new()
        .route("/api/v1/enterprise/license", get(status).post(import))
        .route("/api/v1/enterprise/seat-coverage", get(seat_coverage))
}

fn db(_: sqlx::Error) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

async fn receipt(tx: &mut Tx<'_>, actor: &Operator, event: &'static str) -> Result<(), StatusCode> {
    sqlx::query("INSERT INTO history(actor_id,event) VALUES($1,$2)")
        .bind(actor.id)
        .bind(event)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    check_session(tx, actor).await
}

async fn begin(
    site: &Official,
    headers: &HeaderMap,
    denied: &'static str,
) -> Result<(Tx<'static>, Operator), StatusCode> {
    let (mut tx, actor, _, admin) = lock_human_session(&site.core, headers).await?;
    if !admin {
        receipt(&mut tx, &actor, denied).await?;
        tx.commit().await.map_err(db)?;
        return Err(StatusCode::FORBIDDEN);
    }
    Ok((tx, actor))
}

async fn seat_coverage(
    State(site): State<Official>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, StatusCode> {
    let (mut tx, actor) = begin(&site, &headers, "license.coverage_denied").await?;
    let coverage = SeatCoverage::read(&mut tx).await.map_err(error)?;
    receipt(&mut tx, &actor, "admin.seat_coverage_inspected").await?;
    tx.commit().await.map_err(db)?;
    Ok(private_json(coverage))
}

async fn status(
    State(site): State<Official>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, StatusCode> {
    let (mut tx, actor) = begin(&site, &headers, "license.inspection_denied").await?;
    lock_decision(&mut tx).await?;
    // Read after any wait in the projection so a crossed boundary is visible.
    receipt(&mut tx, &actor, "admin.license_inspected").await?;
    let report = site.licenses.report_in(&mut tx).await.map_err(error)?;
    check_session(&mut tx, &actor).await?;
    tx.commit().await.map_err(db)?;
    Ok(private_json(report))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    key: String,
}

async fn import(
    State(site): State<Official>,
    headers: HeaderMap,
    body: Result<Json<Import>, JsonRejection>,
) -> Result<impl IntoResponse, StatusCode> {
    let (mut tx, actor) = begin(&site, &headers, "license.import_denied").await?;
    let Json(input) = match body {
        Ok(input) => input,
        Err(rejection) => {
            // Parser diagnostics may contain parts of the submitted file.
            receipt(&mut tx, &actor, "license.import_invalid").await?;
            tx.commit().await.map_err(db)?;
            return Err(rejection.status());
        }
    };
    // Never wait for the import lock while holding a session that an
    // existing importer may need to shorten. A concurrent decision can retry.
    let free: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('oe:enterprise:license',0))",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    if !free {
        receipt(&mut tx, &actor, "license.import_busy").await?;
        tx.commit().await.map_err(db)?;
        return Err(StatusCode::CONFLICT);
    }

    // Keep the provisional receipt and all grant changes in one savepoint.
    // If the file expires during projection, retain only a refusal.
    let mut candidate = tx.begin().await.map_err(db)?;
    let outcome = match site.licenses.stage_import(&mut candidate, &input.key).await {
        Ok(staged) => {
            let event = if staged.duplicate {
                "license.import_duplicate"
            } else {
                "license.imported"
            };
            receipt(&mut candidate, &actor, event).await?;
            staged.finish()
        }
        Err(failure) => Err(failure),
    };
    match outcome {
        Ok(status) => {
            candidate.commit().await.map_err(db)?;
            tx.commit().await.map_err(db)?;
            Ok(private_json(status))
        }
        Err(failure) => {
            candidate.rollback().await.map_err(db)?;
            let event = match &failure {
                Error::Invalid(Invalid::Expired) => "license.import_expired",
                Error::Invalid(_) => "license.import_invalid",
                Error::Series | Error::Revision => "license.import_conflict",
                _ => return Err(error(failure)),
            };
            receipt(&mut tx, &actor, event).await?;
            tx.commit().await.map_err(db)?;
            Err(error(failure))
        }
    }
}
