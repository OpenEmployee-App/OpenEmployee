use axum::response::IntoResponse;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Query, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    routing::get,
};
use chrono::{DateTime, Utc};
use openemployee_store::Store;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

mod access_reviews;
#[cfg(test)]
mod collection_audit;
mod destinations;
#[cfg(test)]
mod gateway_audit;
pub(crate) mod host_proof;
mod license_admin;
use license_admin::routes as license_routes;
#[cfg(test)]
mod license_audit;
#[cfg(test)]
mod policy_audit;
pub(crate) mod posture;
mod proof_audit;
mod quarantine;
mod reports;
pub(crate) use reports::{Operator, check_session, lock_admin_session, lock_human_session};
mod retention;
#[cfg(test)]
mod rollout_denials;
pub(crate) mod workload_bindings;

use crate::{
    entitlement::Verifier,
    licenses::{Error, Licenses},
};

#[derive(Clone)]
struct Official {
    core: Store,
    licenses: Licenses,
}

pub async fn routes(
    core: Store,
    key: Option<std::sync::Arc<openemployee_store::Keyring>>,
    router: Router,
) -> anyhow::Result<Router> {
    let licenses = Licenses::open(core.postgres().clone(), Verifier::distribution()?).await?;
    let transport =
        crate::delivery::Delivery::open(core.postgres().clone(), licenses.clone()).await?;
    reports::install(core.postgres()).await?;
    access_reviews::install(core.postgres()).await?;
    posture::install(core.postgres()).await?;
    host_proof::install(core.postgres()).await?;
    quarantine::install(core.postgres()).await?;
    workload_bindings::install(core.postgres()).await?;
    let collaboration = crate::collaboration::mount(core.clone(), licenses.clone()).await?;
    let provisioning = crate::scim::mount(core.clone(), licenses.clone()).await?;
    let saml = crate::saml::routes(core.clone(), licenses.clone()).await?;
    let rollouts = crate::rollouts::mount(core.clone(), licenses.clone()).await?;
    let sso = crate::oidc::routes(
        crate::oidc::Identity::open(core.clone(), licenses.clone(), key.clone()).await?,
    );
    let router = crate::branding::with_appearance(
        router.merge(saml).merge(sso),
        core.clone(),
        licenses.clone(),
    )
    .await?
    .layer(axum::Extension(openemployee::ReviewProofScript(
        include_str!("../assets/review-proof.js"),
    )));
    let site = Official {
        core: core.clone(),
        licenses: licenses.clone(),
    };
    let send_enabled = key.is_some();
    let reports = reports::start(site.clone(), transport, key);
    let official = router.merge(
        Router::new()
            .route("/assets/enterprise.js", get(admin_script))
            .route("/assets/enterprise.css", get(admin_styles))
            .route("/assets/company-policy.js", get(policy_script))
            .route("/assets/role-releases.js", get(release_script))
            .route("/assets/reports.js", get(report_script))
            .route("/assets/retention.js", get(retention_script))
            .route("/assets/access-reviews.js", get(access_review_script))
            .route("/assets/quarantine.js", get(quarantine_script))
            .route("/assets/workload-bindings.js", get(workload_script))
            .merge(license_routes())
            .merge(access_reviews::routes())
            .merge(posture::routes())
            .merge(host_proof::routes())
            .merge(quarantine::routes())
            .merge(workload_bindings::routes())
            .route("/api/v1/enterprise/audit", get(audit))
            .merge(destinations::routes())
            .merge(retention::routes())
            .merge(reports::routes(send_enabled).layer(axum::Extension(reports)))
            .route("/api/v1/enterprise/supervision", get(supervision))
            .layer(DefaultBodyLimit::max(16_384))
            .with_state(site)
            .merge(crate::controls::routes(core, licenses.clone()))
            .merge(provisioning)
            .merge(collaboration)
            .merge(rollouts),
    );
    // Protect the fully assembled official router, including Core handlers.
    // An SSO session is Enterprise-managed even though Community owns its
    // common session table and bearer format.
    Ok(official.route_layer(middleware::from_fn_with_state(
        licenses,
        identity_session_guard,
    )))
}

async fn identity_session_guard(
    State(licenses): State<Licenses>,
    request: Request,
    next: Next,
) -> axum::response::Response {
    let Some(token) = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
    else {
        return next.run(request).await;
    };
    match licenses.verify_identity_session(token).await {
        Ok(Some(false)) => StatusCode::UNAUTHORIZED.into_response(),
        Ok(Some(true) | None) => next.run(request).await,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn admin_script() -> impl axum::response::IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/enterprise.js"),
    )
}

async fn report_script() -> impl axum::response::IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/reports.js"),
    )
}

async fn retention_script() -> impl axum::response::IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/retention.js"),
    )
}

async fn access_review_script() -> impl axum::response::IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/access-reviews.js"),
    )
}

async fn quarantine_script() -> impl axum::response::IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/quarantine.js"),
    )
}

async fn workload_script() -> impl axum::response::IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/workload-bindings.js"),
    )
}

async fn admin_styles() -> impl axum::response::IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../assets/enterprise.css"),
    )
}

async fn policy_script() -> impl axum::response::IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/company-policy.js"),
    )
}

async fn release_script() -> impl axum::response::IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/role-releases.js"),
    )
}

pub(crate) async fn admin(
    core: &Store,
    headers: &HeaderMap,
) -> Result<openemployee_store::Human, StatusCode> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let actor = core
        .authenticate(token)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    if !core
        .is_admin(&actor)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(actor)
}

pub(crate) fn error(failure: Error) -> StatusCode {
    match failure {
        Error::Inactive => StatusCode::PAYMENT_REQUIRED,
        Error::NoCompany | Error::Revision | Error::Series => StatusCode::CONFLICT,
        Error::Invalid(_) => StatusCode::UNPROCESSABLE_ENTITY,
        Error::Db(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

/// An import can change the entitlement while shortening an existing
/// session. A decision holding session locks must not wait in reverse order.
pub(crate) async fn decision_term(
    licenses: &Licenses,
    db: &mut sqlx::PgConnection,
) -> Result<crate::entitlement::Claims, StatusCode> {
    lock_decision(db).await?;
    licenses.require_in(db).await.map_err(error)
}

async fn proof_term(
    licenses: &Licenses,
    db: &mut sqlx::PgConnection,
) -> Result<crate::entitlement::Claims, StatusCode> {
    lock_decision(db).await?;
    licenses.proof_window(db).await.map_err(error)
}

async fn lock_decision(db: &mut sqlx::PgConnection) -> Result<(), StatusCode> {
    let stable: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock_shared(hashtextextended('oe:enterprise:license',0))",
    )
    .fetch_one(&mut *db)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if !stable {
        return Err(StatusCode::CONFLICT);
    }
    Ok(())
}

// The rollout transaction has already rolled back. Reauthenticate the same
// caller; only the retry marker, never the audit event, depends on the target.
pub(crate) async fn rollout_denied(
    core: &Store,
    licenses: &Licenses,
    headers: &HeaderMap,
    actor: Uuid,
    rollout: Uuid,
) -> Result<(), StatusCode> {
    use sha2::{Digest, Sha256};
    let site = Official {
        core: core.clone(),
        licenses: licenses.clone(),
    };
    let (mut tx, caller) = reports::begin(&site, headers).await?;
    if caller.id != actor {
        return Err(StatusCode::UNAUTHORIZED);
    }
    decision_term(licenses, &mut tx).await?;
    let fingerprint = Sha256::new()
        .chain_update(b"openemployee:release.apply_denied:v1")
        .chain_update(caller.id.as_bytes())
        .chain_update(rollout.as_bytes())
        .finalize();
    let inserted = sqlx::query(
        "INSERT INTO oe_role_rollout_denials(fingerprint)
        VALUES($1) ON CONFLICT DO NOTHING",
    )
    .bind(fingerprint.as_slice())
    .execute(&mut *tx)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if inserted.rows_affected() == 0 {
        return Ok(());
    }
    reports::finish(
        &site,
        tx,
        caller,
        "release.apply_denied",
        serde_json::json!({}),
    )
    .await
}

fn private_json(value: impl Serialize) -> impl axum::response::IntoResponse {
    ([(header::CACHE_CONTROL, "no-store")], Json(value))
}

#[derive(Deserialize)]
struct Page {
    before: Option<i64>,
    limit: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SupervisionPage {
    team: Option<Uuid>,
    before: Option<Uuid>,
    limit: Option<i64>,
    #[serde(default)]
    attention: bool,
}

async fn supervision(
    State(site): State<Official>,
    headers: HeaderMap,
    Query(page): Query<SupervisionPage>,
) -> Result<impl axum::response::IntoResponse, StatusCode> {
    let actor = admin(&site.core, &headers).await?;
    let db = |_: sqlx::Error| StatusCode::SERVICE_UNAVAILABLE;
    let mut tx = site.core.postgres().begin().await.map_err(db)?;
    site.licenses.require_in(&mut tx).await.map_err(error)?;
    let report: serde_json::Value = sqlx::query_scalar(include_str!("supervision.sql"))
        .bind(page.team)
        .bind(page.before)
        .bind(page.attention)
        .bind(page.limit.unwrap_or(50).clamp(1, 100))
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    let logged = sqlx::query(
        "INSERT INTO history(actor_id,event,detail)
         SELECT id,'admin.supervision_inspected',$2 FROM principals
         WHERE id=$1 AND enabled AND kind='admin'",
    )
    .bind(actor.id())
    .bind(serde_json::json!({
        "team":page.team, "before":page.before, "attention":page.attention,
        "seats":report["items"].as_array().into_iter().flatten().map(|s| &s["id"]).collect::<Vec<_>>()
    }))
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    if logged.rows_affected() != 1 {
        return Err(StatusCode::FORBIDDEN);
    }
    site.licenses.require_in(&mut tx).await.map_err(error)?;
    tx.commit().await.map_err(db)?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(report)))
}

#[derive(FromRow, Serialize)]
struct AuditEvent {
    event_id: Uuid,
    stream_epoch: Uuid,
    class: String,
    recorded_at: DateTime<Utc>,
    seq: i64,
    actor_id: Uuid,
    task_id: Option<Uuid>,
    event: String,
    at: DateTime<Utc>,
}

async fn audit(
    State(site): State<Official>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<impl axum::response::IntoResponse, StatusCode> {
    let (mut tx, actor) = reports::begin(&site, &headers).await?;
    let ready: bool = sqlx::query_scalar(
        "SELECT NOT review_required FROM oe_audit_retention WHERE singleton FOR SHARE",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if !ready {
        // Keep the refusal in the restored stream without disclosing any
        // rows or selectors. Export and delivery still await reconciliation.
        reports::finish(
            &site,
            tx,
            actor,
            "admin.audit_export_withheld",
            serde_json::json!({}),
        )
        .await?;
        return Err(StatusCode::CONFLICT);
    }
    let rows: Vec<AuditEvent> = sqlx::query_as(
        "SELECT seq,event_id,stream_epoch,class,actor_id,task_id,event,at,recorded_at
        FROM oe_audit_evidence WHERE retired_at IS NULL AND seq<$1 ORDER BY seq DESC LIMIT $2",
    )
    .bind(page.before.unwrap_or(i64::MAX))
    .bind(page.limit.unwrap_or(100).clamp(1, 1000))
    .fetch_all(&mut *tx)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    reports::finish(
        &site,
        tx,
        actor,
        "admin.audit_exported",
        serde_json::json!({
            "before":page.before,"count":rows.len()
        }),
    )
    .await?;
    Ok(private_json(rows))
}

#[cfg(test)]
mod coverage_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entitlement::tests::{claims, issue, signer};
    use serde_json::{Value, json};

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn supervision_is_licensed_private_and_counts_promises_once(pool: sqlx::PgPool) {
        let core = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = core.seed_fixture().await.unwrap();
        let admin = core.authenticate(&fixture.admin_token).await.unwrap();
        let human = core.add_employee(&admin, "Requester").await.unwrap();
        let token = core.employee_session(&admin, human.id).await.unwrap();
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        let router = Router::new()
            .route("/supervision", get(supervision))
            .with_state(Official {
                core: core.clone(),
                licenses: licenses.clone(),
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/supervision", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::new();
        let page = |query: &str| {
            client
                .get(format!("{url}?{query}"))
                .bearer_auth(&fixture.admin_token)
        };
        assert_eq!(
            page("").send().await.unwrap().status(),
            StatusCode::PAYMENT_REQUIRED
        );
        licenses
            .import(&issue(&issuer, &claims(org, Utc::now())))
            .await
            .unwrap();
        assert_eq!(
            client
                .get(&url)
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        let seat = fixture.seats[0];
        for key in ["one", "two"] {
            let task = core
                .submit(
                    &admin,
                    seat,
                    "Private customer name",
                    json!({"private":"customer record"}),
                    key,
                )
                .await
                .unwrap();
            core.create_commitment(
                &admin,
                task.id,
                "Private outcome",
                Utc::now() + chrono::Duration::days(1),
            )
            .await
            .unwrap();
            sqlx::query("UPDATE tasks SET state=$2 WHERE id=$1")
                .bind(task.id)
                .bind(if key == "one" {
                    "needs_reconciliation"
                } else {
                    "waiting_approval"
                })
                .execute(&pool)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE commitments SET due_at=now()-interval '3 minutes' WHERE seat_id=$1")
            .bind(seat)
            .execute(&pool)
            .await
            .unwrap();
        let first: Value = page("limit=1")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(first["totals"]["seats"], 3);
        assert_eq!(first["totals"]["open_tasks"], 2);
        assert_eq!(first["totals"]["commitments"], 2);
        assert_eq!(first["totals"]["overdue"], 2);
        let cursor = first["next_before"].as_str().unwrap();
        let second: Value = page(&format!("before={cursor}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(second["totals"], first["totals"]);
        assert_eq!(second["items"].as_array().unwrap().len(), 2);
        assert!(second["next_before"].is_null());
        let focus: Value = page("attention=true")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(focus["items"].as_array().unwrap().len(), 1);
        assert_eq!(focus["items"][0]["id"], json!(seat));
        assert_eq!(focus["items"][0]["approvals"], 1);
        assert_eq!(focus["items"][0]["uncertain"], 1);
        assert!(!focus.to_string().contains("Private"));
        let team = focus["items"][0]["team_id"].as_str().unwrap();
        let group: Value = page(&format!("team={team}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(group["totals"]["seats"], 1);
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM history WHERE event='admin.supervision_inspected' AND actor_id=$1")
            .bind(admin.id()).fetch_one(&pool).await.unwrap();
        assert_eq!(count, 4);
        server.abort();
    }
}
