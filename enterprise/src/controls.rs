use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    routing::get,
};
use openemployee_domain::controls::CompanyControls;
use openemployee_store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, types::Json as DbJson};
use uuid::Uuid;

use crate::{api, licenses::Licenses};

#[derive(Clone)]
struct ControlPlane {
    core: Store,
    licenses: Licenses,
}

#[derive(Serialize, FromRow)]
struct Version {
    revision: i64,
    rules: DbJson<CompanyControls>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    expected_revision: i64,
    #[serde(default)]
    remove_review_proof: bool,
    #[serde(default)]
    remove_workspace_proof: bool,
    rules: CompanyControls,
}

pub(crate) fn routes(core: Store, licenses: Licenses) -> Router {
    Router::new()
        .route("/api/v1/enterprise/policy", get(inspect).post(publish))
        .route("/api/v1/enterprise/policy/history", get(history))
        .with_state(ControlPlane { core, licenses })
        .layer(axum::middleware::map_response(
            |mut response: axum::response::Response| async move {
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
struct HistoryPage {
    before: Option<i64>,
    limit: Option<i64>,
}

#[derive(FromRow, Serialize)]
struct PolicyRecord {
    revision: i64,
    rules: DbJson<CompanyControls>,
    created_by: uuid::Uuid,
    created_at: chrono::DateTime<chrono::Utc>,
}

type Tx = sqlx::Transaction<'static, sqlx::Postgres>;
type Result<T> = std::result::Result<T, StatusCode>;

fn db(_: sqlx::Error) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

async fn record(
    tx: &mut sqlx::PgConnection,
    actor: Uuid,
    event: &'static str,
    detail: Value,
) -> Result<()> {
    sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,$2,$3)")
        .bind(actor)
        .bind(event)
        .bind(detail)
        .execute(tx)
        .await
        .map_err(db)?;
    Ok(())
}

enum Decision<T> {
    Accepted(T, &'static str, Value),
    Refused(StatusCode, &'static str),
}

async fn refusal<T>(
    mut tx: Tx,
    actor: api::Operator,
    status: StatusCode,
    event: &'static str,
) -> Result<T> {
    record(&mut tx, actor.id, event, json!({})).await?;
    api::check_session(&mut tx, &actor).await?;
    tx.commit().await.map_err(db)?;
    Err(status)
}

impl ControlPlane {
    async fn licensed<T>(
        &self,
        headers: &HeaderMap,
        withheld: &'static str,
        decide: impl AsyncFnOnce(&mut sqlx::PgConnection, Uuid) -> Result<Decision<T>>,
    ) -> Result<T> {
        let (mut tx, actor) = api::lock_admin_session(&self.core, headers).await?;
        let term = match api::decision_term(&self.licenses, &mut tx).await {
            Ok(term) => term,
            Err(status @ StatusCode::PAYMENT_REQUIRED) => {
                return refusal(tx, actor, status, withheld).await;
            }
            Err(status) => return Err(status),
        };
        let mut staged = tx.begin().await.map_err(db)?;
        let (result, event, details) = match decide(&mut staged, actor.id).await? {
            Decision::Accepted(result, event, details) => (result, event, details),
            Decision::Refused(status, event) => {
                staged.rollback().await.map_err(db)?;
                return refusal(tx, actor, status, event).await;
            }
        };
        record(&mut staged, actor.id, event, details).await?;
        // Publication, approval invalidation and the proposed success event
        // must all roll back if projection spans a signed term boundary.
        let status = match api::decision_term(&self.licenses, &mut staged).await {
            Ok(active) if active == term => None,
            Ok(_) => Some(StatusCode::CONFLICT),
            Err(status @ StatusCode::PAYMENT_REQUIRED) => Some(status),
            Err(status) => return Err(status),
        };
        if let Some(status) = status {
            staged.rollback().await.map_err(db)?;
            return refusal(tx, actor, status, withheld).await;
        }
        api::check_session(&mut staged, &actor).await?;
        staged.commit().await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(result)
    }
}

async fn history(
    State(site): State<ControlPlane>,
    headers: HeaderMap,
    Query(page): Query<HistoryPage>,
) -> Result<Json<Value>> {
    site.licensed(&headers, "admin.policy_history_withheld", async |tx, _| {
        let limit = page.limit.unwrap_or(10).clamp(1, 50);
        let mut rows: Vec<PolicyRecord> = sqlx::query_as(
            "SELECT revision,rules,created_by,created_at FROM company_control_versions
            WHERE ($1::bigint IS NULL OR revision<$1) ORDER BY revision DESC LIMIT $2",
        )
        .bind(page.before)
        .bind(limit + 1)
        .fetch_all(tx)
        .await
        .map_err(db)?;
        let next_before = if rows.len() > limit as usize {
            rows.pop();
            rows.last().map(|row| row.revision)
        } else {
            None
        };
        Ok(Decision::Accepted(
            Json(json!({"items":rows,"next_before":next_before})),
            "admin.policy_history_inspected",
            json!({}),
        ))
    })
    .await
}

async fn inspect(State(site): State<ControlPlane>, headers: HeaderMap) -> Result<Json<Version>> {
    // Administrators can inspect the rules Core still enforces after lapse.
    let (mut tx, actor) = api::lock_admin_session(&site.core, &headers).await?;
    let current = sqlx::query_as(
        "SELECT revision,rules FROM company_control_versions ORDER BY revision DESC LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .unwrap_or_else(|| Version {
        revision: 0,
        rules: DbJson(CompanyControls::default()),
    });
    record(&mut tx, actor.id, "admin.policy_inspected", json!({})).await?;
    api::check_session(&mut tx, &actor).await?;
    tx.commit().await.map_err(db)?;
    Ok(Json(current))
}

impl Update {
    fn valid(&self) -> bool {
        self.rules.validate().is_ok()
            && self
                .rules
                .review_proof
                .as_ref()
                .is_none_or(|proof| !self.remove_review_proof && api::posture::key(proof).is_ok())
            && self.rules.workspace_proof.as_ref().is_none_or(|proof| {
                !self.remove_workspace_proof && api::host_proof::key(proof).is_ok()
            })
    }
}

async fn candidate(
    tx: &mut sqlx::PgConnection,
    actor: Uuid,
    input: Update,
) -> Result<Decision<Version>> {
    let invalid = || {
        Decision::Refused(
            StatusCode::UNPROCESSABLE_ENTITY,
            "policy.publication_invalid",
        )
    };
    if !input.valid() {
        return Ok(invalid());
    }
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:policy',0))")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let (latest, review_required, workspace_required): (i64, bool, bool) = sqlx::query_as(
        "SELECT revision,
            coalesce(jsonb_typeof(rules->'review_proof')='object',false),
            coalesce(jsonb_typeof(rules->'workspace_proof')='object',false)
         FROM company_control_versions ORDER BY revision DESC LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .unwrap_or_default();
    if input.expected_revision != latest {
        return Ok(Decision::Refused(
            StatusCode::CONFLICT,
            "policy.publication_stale",
        ));
    }
    // Older editors may omit a proof field. Withdrawal must be explicit.
    if (review_required && input.rules.review_proof.is_none() && !input.remove_review_proof)
        || (workspace_required
            && input.rules.workspace_proof.is_none()
            && !input.remove_workspace_proof)
    {
        return Ok(Decision::Refused(
            StatusCode::CONFLICT,
            "policy.proof_removal_denied",
        ));
    }
    if let Some(proof) = &input.rules.workspace_proof {
        let registered: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS(SELECT FROM jsonb_each($1) AS w(name,spec)
             WHERE NOT EXISTS(SELECT FROM workspace_hosts h
                 WHERE h.name=w.name AND h.provider=w.spec->>'backend'))",
        )
        .bind(DbJson(&proof.hosts))
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        if !registered {
            return Ok(invalid());
        }
    }
    let revision = latest.checked_add(1).ok_or(StatusCode::CONFLICT)?;
    // Preserve the broker's seat locking order. Approval invalidation and
    // publication become visible together; already dispatched work remains.
    sqlx::query("SELECT id FROM seats ORDER BY id FOR UPDATE")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    sqlx::query("UPDATE seats SET policy_revision=policy_revision+1")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES($1,$2,$3)")
        .bind(revision)
        .bind(DbJson(&input.rules))
        .bind(actor)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    Ok(Decision::Accepted(
        Version {
            revision,
            rules: DbJson(input.rules),
        },
        "policy.published",
        json!({"revision":revision}),
    ))
}

async fn publish(
    State(site): State<ControlPlane>,
    headers: HeaderMap,
    Json(input): Json<Update>,
) -> Result<Json<Version>> {
    site.licensed(
        &headers,
        "policy.publication_withheld",
        async |tx, actor| candidate(tx, actor, input).await,
    )
    .await
    .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entitlement::tests::{claims, issue, signer};

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn only_a_current_license_can_publish_a_policy_revision(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {}", fixture.admin_token).parse().unwrap(),
        );
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        let site = ControlPlane {
            core: store,
            licenses,
        };
        let update = |expected_revision| Update {
            expected_revision,
            remove_review_proof: false,
            remove_workspace_proof: false,
            rules: CompanyControls {
                deny_capabilities: std::collections::BTreeSet::from(["billing.write".into()]),
                ..Default::default()
            },
        };
        assert_eq!(
            publish(State(site.clone()), headers.clone(), Json(update(0)))
                .await
                .err(),
            Some(StatusCode::PAYMENT_REQUIRED)
        );
        site.licenses
            .import(&issue(&issuer, &claims(org, chrono::Utc::now())))
            .await
            .unwrap();
        assert_eq!(
            publish(State(site.clone()), headers.clone(), Json(update(0)))
                .await
                .unwrap()
                .revision,
            1
        );
        assert_eq!(
            publish(State(site.clone()), headers.clone(), Json(update(0)))
                .await
                .err(),
            Some(StatusCode::CONFLICT)
        );
        let seats_changed: i64 =
            sqlx::query_scalar("SELECT count(*) FROM seats WHERE policy_revision=2")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(seats_changed, 3);
        sqlx::query("DELETE FROM oe_entitlements")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            publish(State(site.clone()), headers.clone(), Json(update(1)))
                .await
                .err(),
            Some(StatusCode::PAYMENT_REQUIRED)
        );
        assert!(
            !inspect(State(site), headers)
                .await
                .unwrap()
                .rules
                .allows_effect("billing.write")
        );
    }
}
