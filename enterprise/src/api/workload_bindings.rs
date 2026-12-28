//! Entra registration review. This module cannot issue credentials, contact
//! an issuer or change the connection's existing authority.
use super::{
    Official, decision_term, private_json,
    reports::{Operator, Tx, begin, check_session, finish, lock_admin},
};
use crate::entitlement::Claims;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use openemployee_domain::{Grant, canonical_json, presets::Preset, sha256, valid_resource};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool, types::Json as DbJson};
use uuid::Uuid;

pub mod broker;
pub(crate) mod dispatch;

#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, StatusCode>;
const STALE: StatusCode = StatusCode::CONFLICT;
const INVALID: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;
const CAPABILITY: &str = "chat.channel.read";

fn db(_: sqlx::Error) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

pub(super) async fn install(pool: &PgPool) -> std::result::Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:schema',0))")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("workload_bindings.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("workload_bindings/lifecycle.sql"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

pub(super) fn routes() -> Router<Official> {
    Router::new()
        .route(
            "/api/v1/enterprise/workload-bindings",
            get(inspect).post(stage),
        )
        .route(
            "/api/v1/enterprise/workload-bindings/{id}/review",
            post(review),
        )
        .route(
            "/api/v1/enterprise/workload-bindings/withdrawal",
            get(withdrawal),
        )
        .route(
            "/api/v1/enterprise/workload-bindings/{id}/withdraw",
            post(withdraw),
        )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stage {
    seat_id: Uuid,
    expected_seat_revision: i64,
    binding_id: Uuid,
    tenant_id: Uuid,
    client_id: Uuid,
    issuer: String,
    minutes: i32,
}

// Keep the literal issuer. A normalized URL, shortened path or different
// trailing slash must never stand for the identity the operator reviewed.
fn valid_issuer(text: &str) -> bool {
    text.len() <= 512
        && text.starts_with("https://")
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":/._-".contains(&b))
        && reqwest::Url::parse(text).is_ok_and(|url| {
            url.domain().is_some_and(|domain| domain.contains('.'))
                && url.port().is_none()
                && (url.as_str() == text
                    || (url.path() == "/" && url.as_str() == format!("{text}/")))
        })
}

#[derive(Deserialize, FromRow, Serialize)]
struct Authority {
    seat_id: Uuid,
    name: String,
    control_revision: i64,
    principal_id: Uuid,
    role_digest: String,
    team_id: Uuid,
    owner_id: Uuid,
    owner_revision: Uuid,
    stream_epoch: Uuid,
    tenant_id: Uuid,
    binding_id: Uuid,
    grant_id: Uuid,
    grant: DbJson<Grant>,
    policy_review: bool,
}

async fn authority(
    tx: &mut Tx<'_>,
    seat: Uuid,
    binding: Uuid,
    owner: Uuid,
    client: Uuid,
) -> Result<Option<Authority>> {
    // Match retirement's lock order, then check the live principal and grant
    // in a fresh statement after any wait for the seat.
    sqlx::query("SELECT id FROM seats WHERE id=$1 FOR SHARE")
        .bind(seat)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    let row: Option<Authority> = sqlx::query_as(include_str!("workload_bindings/authority.sql"))
        .bind(seat)
        .bind(binding)
        .bind(owner)
        .bind(client)
        .bind(Preset::Teams.default_endpoint())
        .bind(CAPABILITY)
        .bind(DbJson(&Preset::Teams.operations()[0]))
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?;
    Ok(row.filter(|a| {
        let grant = &a.grant;
        grant.capability == CAPABILITY
            && !grant.include_children
            && grant.arguments.is_empty()
            && valid_resource(&grant.resource)
            && grant
                .resource
                .split_once('/')
                .is_some_and(|(team, channel)| {
                    Uuid::parse_str(team).is_ok_and(|id| !id.is_nil() && id.to_string() == team)
                        && !channel.contains('/')
                })
    }))
}

fn registration(
    id: Uuid,
    a: &Authority,
    term: &Claims,
    client: Uuid,
    issuer: &str,
    expires: DateTime<Utc>,
) -> Value {
    json!({
        "id":id, "authority":a, "organization_id":term.organization_id,
        "license_id":term.license_id, "license_revision":term.revision, "expires_at":expires,
        "identity":{
            "client_id":client, "tenant_id":a.tenant_id, "issuer":issuer,
            "subject":format!("urn:openemployee:{}:seat:{}:principal:{}", term.organization_id,a.seat_id,a.principal_id),
            "audience":"api://AzureADTokenExchange",
            "resource":"https://graph.microsoft.com",
            "scope":"https://graph.microsoft.com/.default",
            "application_role":"Channel.ReadBasic.All"
        }
    })
}

#[derive(FromRow)]
struct Record {
    id: Uuid,
    seat_id: Uuid,
    binding_id: Uuid,
    tenant_id: Uuid,
    client_id: Uuid,
    owner_id: Uuid,
    registration: Value,
    digest: String,
    expires_at: DateTime<Utc>,
    reviewed_at: Option<DateTime<Utc>>,
}

impl Record {
    fn view(&self, status: &str) -> Value {
        json!({"id": self.id, "status":status, "registration": self.registration,
            "digest": self.digest, "reviewed_at":self.reviewed_at,
            "provider_use":"not_approved", "credential_issuance":"unavailable"})
    }

    async fn status(&self, tx: &mut Tx<'_>, term: &Claims) -> Result<&'static str> {
        let Some(a) = authority(
            tx,
            self.seat_id,
            self.binding_id,
            self.owner_id,
            self.client_id,
        )
        .await?
        else {
            return Ok("stale");
        };
        let current: bool = sqlx::query_scalar("SELECT clock_timestamp()<$1")
            .bind(self.expires_at)
            .fetch_one(&mut **tx)
            .await
            .map_err(db)?;
        if !current {
            return Ok("expired");
        }
        let issuer = self.registration["identity"]["issuer"]
            .as_str()
            .unwrap_or_default();
        let expected = registration(self.id, &a, term, self.client_id, issuer, self.expires_at);
        if self.tenant_id != a.tenant_id
            || !valid_issuer(issuer)
            || self.registration != expected
            || sha256(&canonical_json(&expected)) != self.digest
        {
            return Ok("stale");
        }
        Ok(if self.reviewed_at.is_some() {
            "reviewed"
        } else {
            "staged"
        })
    }
}

async fn stage(
    State(site): State<Official>,
    headers: HeaderMap,
    Json(input): Json<Stage>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = begin(&site, &headers).await?;
    if !valid_issuer(&input.issuer)
        || input.client_id.is_nil()
        || input.tenant_id.is_nil()
        || !(1..=1440).contains(&input.minutes)
    {
        return Err(INVALID);
    }
    // One tenant per deployment. Serialize only the short stage transaction,
    // including the first pair of simultaneous registrations.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:workload',0))")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let a = authority(
        &mut tx,
        input.seat_id,
        input.binding_id,
        actor.id,
        input.client_id,
    )
    .await?
    .ok_or(STALE)?;
    if a.control_revision != input.expected_seat_revision || a.tenant_id != input.tenant_id {
        return Err(STALE);
    }
    let expires: DateTime<Utc> = sqlx::query_scalar(
        "SELECT least(clock_timestamp()+make_interval(mins=>$1),$2::timestamptz,$3::timestamptz)",
    )
    .bind(input.minutes)
    .bind(term.valid_until)
    .bind(a.grant.expires_at)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    let id = Uuid::new_v4();
    let plan = registration(id, &a, &term, input.client_id, &input.issuer, expires);
    let digest = sha256(&canonical_json(&plan));
    let row:Record = sqlx::query_as(
        "INSERT INTO oe_workload_bindings(id,seat_id,binding_id,tenant_id,client_id,owner_id,registration,digest,expires_at)
         SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9
         WHERE NOT EXISTS(SELECT FROM oe_workload_bindings WHERE tenant_id<>$4 AND withdrawn_at IS NULL)
           AND $9>clock_timestamp() ON CONFLICT DO NOTHING RETURNING *")
        .bind(id).bind(a.seat_id).bind(a.binding_id).bind(a.tenant_id).bind(input.client_id)
        .bind(actor.id).bind(plan).bind(&digest).bind(expires)
        .fetch_optional(&mut *tx).await.map_err(db)?.ok_or(STALE)?;
    let view = row.view("staged");
    finish(
        &site,
        tx,
        actor,
        "identity.workload_staged",
        json!({"id":id,"seat_id":row.seat_id,"digest":digest}),
    )
    .await?;
    Ok((StatusCode::CREATED, private_json(view)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    seat_id: Uuid,
}

async fn inspect(
    State(site): State<Official>,
    headers: HeaderMap,
    Query(q): Query<Selection>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = begin(&site, &headers).await?;
    let row: Record = sqlx::query_as(
        "SELECT * FROM oe_workload_bindings WHERE seat_id=$1 AND withdrawn_at IS NULL FOR SHARE",
    )
    .bind(q.seat_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(StatusCode::NOT_FOUND)?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let mut view = row.view(row.status(&mut tx, &term).await?);
    if let Some(state) = broker::exposure(&mut tx, row.id).await? {
        view["lifecycle"] = state;
    }
    finish(
        &site,
        tx,
        actor,
        "identity.workload_inspected",
        json!({"id":row.id}),
    )
    .await?;
    Ok(private_json(view))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    digest: String,
    identity: Value,
}

async fn review(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Review>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = begin(&site, &headers).await?;
    let row: Record = sqlx::query_as(
        "SELECT * FROM oe_workload_bindings WHERE id=$1 AND owner_id=$2 AND reviewed_at IS NULL
           AND withdrawn_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .bind(actor.id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(STALE)?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    if input.digest != row.digest
        || input.identity != row.registration["identity"]
        || row.status(&mut tx, &term).await? != "staged"
    {
        return Err(STALE);
    }
    sqlx::query(
        "INSERT INTO history(actor_id,event,detail) VALUES($1,'identity.workload_reviewed',$2)",
    )
    .bind(actor.id)
    .bind(json!({"id":id,"seat_id":row.seat_id,"digest":row.digest}))
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    // A wait behind the audit stream must not extend the review window.
    check_session(&mut tx, &actor).await?;
    let current = decision_term(&site.licenses, &mut tx).await?;
    if current != term {
        return Err(STALE);
    }
    let saved: Record = sqlx::query_as(
        "WITH stamp AS (SELECT clock_timestamp() AS at)
        UPDATE oe_workload_bindings b SET reviewed_at=stamp.at FROM stamp
        WHERE id=$1 AND stamp.at<expires_at RETURNING b.*",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(STALE)?;
    tx.commit().await.map_err(db)?;
    Ok(private_json(saved.view("reviewed")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Withdrawal {
    digest: String,
}

async fn local_admin(site: &Official, headers: &HeaderMap) -> Result<(Tx<'static>, Operator)> {
    let (mut tx, actor) = lock_admin(site, headers).await?;
    // Local withdrawal remains possible without a paid term. A managed login
    // cannot use this exception to survive its own entitlement.
    let local: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM sessions s WHERE s.session_id=$1
         AND s.proof_kind IS NULL AND s.passkey_parent IS NULL
         AND NOT EXISTS(SELECT FROM oe_enterprise_identity_sessions i WHERE i.digest=s.digest))",
    )
    .bind(actor.session)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    if !local {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok((tx, actor))
}

// The operator may no longer have the original response when the license
// lapses. Return only the exact selectors needed to withdraw this one record.
async fn withdrawal(
    State(site): State<Official>,
    headers: HeaderMap,
    Query(q): Query<Selection>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = local_admin(&site, &headers).await?;
    let (id,digest):(Uuid,String)=sqlx::query_as(
        "SELECT id,digest FROM oe_workload_bindings WHERE seat_id=$1 AND withdrawn_at IS NULL FOR SHARE")
        .bind(q.seat_id).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(StatusCode::NOT_FOUND)?;
    sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,'identity.workload_withdrawal_inspected',$2)")
        .bind(actor.id).bind(json!({"id":id})).execute(&mut *tx).await.map_err(db)?;
    check_session(&mut tx, &actor).await?;
    tx.commit().await.map_err(db)?;
    Ok(private_json(
        json!({"id":id,"seat_id":q.seat_id,"digest":digest}),
    ))
}

async fn withdraw(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Withdrawal>,
) -> Result<StatusCode> {
    let (mut tx, actor) = local_admin(&site, &headers).await?;
    let seat: Uuid = sqlx::query_scalar(
        "UPDATE oe_workload_bindings SET withdrawn_by=$2,withdrawn_at=clock_timestamp()
        WHERE id=$1 AND withdrawn_at IS NULL AND digest=$3 RETURNING seat_id",
    )
    .bind(id)
    .bind(actor.id)
    .bind(&input.digest)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(STALE)?;
    // Stop uses of the current generation locally. Only an independently
    // confirmed provider withdrawal or expiry resolves external exposure.
    sqlx::query(
        "UPDATE oe_workload_enrollments SET retired_at=clock_timestamp()
         WHERE registration_id=$1 AND retired_at IS NULL",
    )
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query(
        "INSERT INTO history(actor_id,event,detail) VALUES($1,'identity.workload_withdrawn',$2)",
    )
    .bind(actor.id)
    .bind(json!({"id":id,"seat_id":seat}))
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    check_session(&mut tx, &actor).await?;
    tx.commit().await.map_err(db)?;
    Ok(StatusCode::NO_CONTENT)
}
