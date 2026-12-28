//! Named reviews. A campaign schedules appointments, never a bulk decision.
use super::{
    Official, decision_term, private_json,
    reports::{Operator, Tx, begin, finish},
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Acquire, PgPool};
use uuid::Uuid;

mod cycles;
mod group_requests;
mod group_roles;
mod receipts;
mod suspensions;
#[cfg(test)]
pub(super) mod tests;
pub(super) use cycles::run;

type Result<T> = std::result::Result<T, StatusCode>;
const STALE: StatusCode = StatusCode::CONFLICT;
const MISSING: StatusCode = StatusCode::NOT_FOUND;

fn db(_: sqlx::Error) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

pub(super) async fn install(pool: &PgPool) -> std::result::Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:schema',0))")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("../oidc_bindings.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("../saml/bindings.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("access_reviews.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("access_reviews/group_requests.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("access_reviews/group_roles.sql"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

pub(super) fn routes() -> Router<Official> {
    Router::new()
        .route(
            "/api/v1/enterprise/access-reviews",
            get(admin_list).post(open),
        )
        .route("/api/v1/enterprise/access-reviews/mine", get(assigned))
        .route(
            "/api/v1/enterprise/access-reviews/mine/receipt",
            post(receipts::check),
        )
        .route(
            "/api/v1/enterprise/access-reviews/campaigns",
            post(campaign),
        )
        .route(
            "/api/v1/enterprise/access-reviews/campaigns/{id}/stop-repeats",
            post(cycles::stop),
        )
        .route(
            "/api/v1/enterprise/access-reviews/campaigns/{id}/withdraw",
            post(withdraw_campaign),
        )
        .route(
            "/api/v1/enterprise/access-reviews/{id}/decision",
            post(decide),
        )
        .route(
            "/api/v1/enterprise/access-reviews/{id}/withdraw",
            post(withdraw),
        )
        .route("/api/v1/enterprise/access-reviews/suspend", post(suspend))
        .route(
            "/api/v1/enterprise/access-reviews/suspensions",
            get(suspensions::list),
        )
        .route(
            "/api/v1/enterprise/access-reviews/group-roles",
            post(group_roles::open),
        )
        .route(
            "/api/v1/enterprise/access-reviews/group-roles/{id}/decision",
            post(group_roles::decide),
        )
        .route(
            "/api/v1/enterprise/access-reviews/group-roles/{id}/withdraw",
            post(group_roles::withdraw),
        )
        .route(
            "/api/v1/enterprise/access-reviews/group-requests",
            post(group_requests::open),
        )
        .route(
            "/api/v1/enterprise/access-reviews/group-requests/campaigns",
            post(group_requests::campaigns::open),
        )
        .route(
            "/api/v1/enterprise/access-reviews/group-requests/campaigns/{id}/withdraw",
            post(group_requests::campaigns::withdraw),
        )
        .route(
            "/api/v1/enterprise/access-reviews/group-requests/campaigns/{id}/stop-repeats",
            post(group_requests::repeats::stop),
        )
        .route(
            "/api/v1/enterprise/access-reviews/group-requests/{id}/decision",
            post(group_requests::decide),
        )
        .route(
            "/api/v1/enterprise/access-reviews/group-requests/{id}/withdraw",
            post(group_requests::withdraw),
        )
}

fn reference(text: &str) -> Result<()> {
    if !(1..=64).contains(&text.len())
        || !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
    {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    Ok(())
}

async fn reviewer(site: &Official, headers: &HeaderMap) -> Result<(Tx<'static>, Operator)> {
    let (tx, operator, _) = independent_employee(site, headers).await?;
    Ok((tx, operator))
}

pub(super) async fn independent_employee(
    site: &Official,
    headers: &HeaderMap,
) -> Result<(Tx<'static>, Operator, openemployee_store::Human)> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let actor = site
        .core
        .authenticate(token)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let mut tx = site.core.postgres().begin().await.map_err(db)?;
    site.licenses
        .require_in(&mut tx)
        .await
        .map_err(super::error)?;
    // A session issued by an administrator for another employee is not an
    // independent decision. Verify the employee's own enrolled sign-in.
    let session = sqlx::query_scalar(
        "SELECT s.session_id FROM sessions s JOIN principals p ON p.id=s.principal_id
         JOIN local_passkey_accounts k ON k.principal_id=p.id
         WHERE p.id=$1 AND p.kind='employee' AND p.enabled AND s.digest=$2
           AND s.passkey_id IS NOT NULL AND s.revoked_at IS NULL
           AND s.expires_at>clock_timestamp() AND local_session_eligible(s)
         FOR SHARE OF p,s,k",
    )
    .bind(actor.id())
    .bind(Sha256::digest(token.as_bytes()).to_vec())
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(StatusCode::FORBIDDEN)?;
    Ok((
        tx,
        Operator {
            id: actor.id(),
            session,
        },
        actor,
    ))
}

// Bindings can be added through a separate CLI process. Hold its rare
// writes until the decision commits; ordinary sign-in reads still proceed.
async fn guard_bindings(tx: &mut Tx<'_>) -> Result<()> {
    sqlx::query("LOCK TABLE oe_oidc_bindings,oe_saml_bindings IN SHARE MODE")
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    Ok(())
}

// Use the same order as local role edits and employee departure. The subject
// and reviewer are locked before the exclusive authority write barrier.
async fn lock(tx: &mut Tx<'_>, ids: &[Uuid]) -> Result<()> {
    sqlx::query("SELECT id FROM principals WHERE id=ANY($1) ORDER BY id FOR SHARE")
        .bind(ids)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:local-access',0))")
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    role_id: Uuid,
    revision: i64,
    subject_id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    grant: Grant,
    reviewer_id: Uuid,
    purpose: String,
    reference: String,
    review_minutes: i32,
    limit_minutes: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Campaign {
    grants: Vec<Grant>,
    reviewer_id: Uuid,
    purpose: String,
    reference: String,
    start_minutes: i32,
    review_minutes: i32,
    limit_minutes: i32,
    repeat: Option<cycles::Repeat>,
    remind_minutes: Option<i32>,
}

async fn open(
    State(site): State<Official>,
    headers: HeaderMap,
    Json(request): Json<Start>,
) -> Result<impl IntoResponse> {
    start(
        site,
        headers,
        Campaign {
            grants: vec![request.grant],
            reviewer_id: request.reviewer_id,
            purpose: request.purpose,
            reference: request.reference,
            start_minutes: 0,
            review_minutes: request.review_minutes,
            limit_minutes: request.limit_minutes,
            repeat: None,
            remind_minutes: None,
        },
        None,
    )
    .await
}

async fn campaign(
    State(site): State<Official>,
    headers: HeaderMap,
    Json(request): Json<Campaign>,
) -> Result<impl IntoResponse> {
    start(site, headers, request, Some(Uuid::new_v4())).await
}

async fn start(
    site: Official,
    headers: HeaderMap,
    request: Campaign,
    campaign: Option<Uuid>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = begin(&site, &headers).await?;
    reference(&request.reference)?;
    if (campaign.is_some() && !(2..=25).contains(&request.grants.len()))
        || !(0..=10080).contains(&request.start_minutes)
        || !(1..=10080).contains(&request.review_minutes)
        || request.limit_minutes <= request.start_minutes + request.review_minutes
        || request.limit_minutes > 43200
        || request.purpose.trim().is_empty()
        || request.purpose.len() > 240
        || request.purpose.chars().any(char::is_control)
        || request.reviewer_id == actor.id
    {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    cycles::validate(&request)?;
    let mut roles = Vec::new();
    let mut revisions = Vec::new();
    let mut subjects = Vec::new();
    for grant in &request.grants {
        if grant.subject_id == request.reviewer_id
            || grant.subject_id == actor.id
            || roles.contains(&grant.role_id)
        {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        roles.push(grant.role_id);
        subjects.push(grant.subject_id);
        revisions.push(grant.revision);
    }
    let mut participants = subjects.clone();
    participants.push(request.reviewer_id);
    lock(&mut tx, &participants).await?;
    guard_bindings(&mut tx).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    // All items share one clock and one snapshot. Reject the entire request
    // if even one appointment is ineligible or already reserved for review.
    let mut staged = tx.begin().await.map_err(db)?;
    let rows:Vec<(Uuid,Uuid)>=sqlx::query_as(
        "WITH cutoff AS (SELECT clock_timestamp() AS t),
         wanted AS (SELECT * FROM unnest($1::uuid[],$2::bigint[],$3::uuid[])
           WITH ORDINALITY AS x(role_id,revision,subject_id,position))
         INSERT INTO oe_access_reviews(role_id,role_revision,role_label,permissions,prior_expiry,
         subject_id,subject_revision,owner_id,owner_revision,reviewer_id,reviewer_revision,account_revision,
         license_id,license_revision,stream_epoch,purpose,reference,opened_at,deadline,limit_until,
         campaign_id,starts_at)
         SELECT g.id,g.revision,g.label,g.permissions,g.expires_at,g.subject_id,g.subject_revision,
            a.id,a.identity_revision,r.id,r.identity_revision,k.revision,$6,$7,t.stream_epoch,$8,$9,c.t,
            least(c.t+make_interval(mins=>$10),$12),c.t+make_interval(mins=>$11),
            $13,CASE WHEN $13::uuid IS NOT NULL THEN c.t+make_interval(mins=>$14) END
         FROM wanted w JOIN oe_reviewable_grants g
           ON g.id=w.role_id AND g.revision=w.revision AND g.subject_id=w.subject_id
         JOIN principals a ON a.id=$4
         JOIN principals r ON r.id=$5 AND r.enabled AND r.kind='employee'
         JOIN local_passkey_accounts k ON k.principal_id=r.id AND NOT k.suspended
         JOIN oe_audit_retention t ON t.singleton AND NOT t.review_required CROSS JOIN cutoff c
         WHERE c.t+make_interval(mins=>$14)<$12
          AND NOT EXISTS(SELECT FROM oe_review_accounts(g.subject_id) linked WHERE linked.id=r.id)
          AND (g.expires_at IS NULL OR c.t+make_interval(mins=>$11)<g.expires_at)
          AND EXISTS(SELECT FROM local_passkeys WHERE principal_id=r.id)
          AND NOT EXISTS(SELECT FROM oe_access_review_state prior WHERE prior.role_id=g.id
            AND prior.role_revision=g.revision AND prior.status IN ('scheduled','pending')
            AND prior.license_id=$6 AND prior.license_revision=$7)
         ORDER BY w.position RETURNING id,role_id"
    ).bind(&roles).bind(&revisions).bind(&subjects).bind(actor.id).bind(request.reviewer_id)
        .bind(term.license_id).bind(i64::from(term.revision)).bind(request.purpose.trim()).bind(&request.reference)
        .bind(request.review_minutes+request.start_minutes).bind(request.limit_minutes).bind(term.valid_until)
        .bind(campaign).bind(request.start_minutes)
        .fetch_all(&mut *staged).await.map_err(db)?;
    let complete = match campaign {
        _ if rows.len() != roles.len() => false,
        Some(id) => cycles::record(&mut staged, id, &request, term.valid_until).await?,
        None => true,
    };
    if !complete {
        staged.rollback().await.map_err(db)?;
        let event = if campaign.is_some() {
            "access_review.campaign_open_denied"
        } else {
            "access_review.open_denied"
        };
        return refuse(&site, tx, &actor, &term, event).await;
    }
    staged.commit().await.map_err(db)?;
    let (event, details) = if let Some(id) = campaign {
        let items: Vec<_> = rows
            .into_iter()
            .map(|(id, role_id)| json!({"id":id,"role_id":role_id}))
            .collect();
        (
            "access_review.campaign_opened",
            json!({"id":id,"items":items}),
        )
    } else {
        ("access_review.opened", json!({"id":rows[0].0}))
    };
    record_decision(&site, &mut tx, &actor, &term, event, details.clone()).await?;
    tx.commit().await.map_err(db)?;
    Ok((StatusCode::CREATED, private_json(details)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    reference: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    decision: Outcome,
    reference: String,
}
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Keep,
    Limit,
    Suspend,
}

async fn decide(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Decision>,
) -> Result<StatusCode> {
    let (mut tx, actor) = reviewer(&site, &headers).await?;
    reference(&input.reference)?;
    let (subject, owner): (Uuid, Uuid) = sqlx::query_as(
        "SELECT subject_id,owner_id FROM oe_access_reviews WHERE id=$1 AND reviewer_id=$2",
    )
    .bind(id)
    .bind(actor.id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(MISSING)?;
    lock(&mut tx, &[subject, owner]).await?;
    guard_bindings(&mut tx).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    // The journal can block past the deadline. Keep the appointment, role
    // change and provisional success together until that write completes.
    let mut staged = tx.begin().await.map_err(db)?;
    if apply(&site, &mut staged, &actor, &term, id, input).await? {
        staged.commit().await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Ok(StatusCode::NO_CONTENT);
    }
    staged.rollback().await.map_err(db)?;
    let refusal: String = sqlx::query_scalar(
        "SELECT CASE WHEN outcome='withdrawn' THEN 'access_review.withdrawn_decision_denied'
                 WHEN outcome IS NOT NULL THEN 'access_review.completed_decision_denied'
                 WHEN deadline<=clock_timestamp() THEN 'access_review.expired_decision_denied'
                 ELSE 'access_review.decision_denied' END
         FROM oe_access_reviews WHERE id=$1 AND reviewer_id=$2 FOR UPDATE",
    )
    .bind(id)
    .bind(actor.id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(MISSING)?;
    refuse(&site, tx, &actor, &term, &refusal).await
}

// Record the operation, never a caller-supplied target or a claimed owner.
// An unknown target and another owner's appointment must look identical.
async fn refuse<T>(
    site: &Official,
    mut tx: Tx<'_>,
    actor: &Operator,
    term: &crate::entitlement::Claims,
    event: &str,
) -> Result<T> {
    record_decision(site, &mut tx, actor, term, event, json!({})).await?;
    tx.commit().await.map_err(db)?;
    Err(STALE)
}

async fn record_decision(
    site: &Official,
    tx: &mut Tx<'_>,
    actor: &Operator,
    term: &crate::entitlement::Claims,
    event: &str,
    detail: Value,
) -> Result<()> {
    sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,$2,$3)")
        .bind(actor.id)
        .bind(event)
        .bind(detail)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    super::reports::check_session(tx, actor).await?;
    let current = site.licenses.require_in(tx).await.map_err(super::error)?;
    if current.license_id != term.license_id || current.revision != term.revision {
        return Err(STALE);
    }
    Ok(())
}

async fn apply(
    site: &Official,
    tx: &mut Tx<'_>,
    actor: &Operator,
    term: &crate::entitlement::Claims,
    id: Uuid,
    input: Decision,
) -> Result<bool> {
    let (status, event) = match input.decision {
        Outcome::Keep => ("kept", "access_review.kept"),
        Outcome::Limit => ("limited", "access_review.limited"),
        Outcome::Suspend => ("suspended", "access_review.suspended"),
    };
    let updated:Option<(Uuid,i64)>=sqlx::query_as(
        "UPDATE oe_access_reviews a SET outcome=$1,decided_by=$2,decided_at=clock_timestamp(),evidence=$3
         FROM oe_access_review_state v WHERE a.id=$4 AND v.id=a.id AND a.outcome IS NULL
          AND v.status='pending' AND a.reviewer_id=$2 AND a.license_id=$5 AND a.license_revision=$6
          AND a.deadline>clock_timestamp() RETURNING a.role_id,a.role_revision"
    ).bind(status).bind(actor.id).bind(&input.reference).bind(id).bind(term.license_id)
        .bind(i64::from(term.revision)).fetch_optional(&mut **tx).await.map_err(db)?;
    let Some((role, revision)) = updated else {
        return Ok(false);
    };
    if !matches!(input.decision, Outcome::Keep) {
        let changed=sqlx::query(
            "UPDATE local_roles r SET enabled=$1,expires_at=CASE WHEN $1 THEN a.limit_until ELSE r.expires_at END,
             revision=r.revision+1,updated_by=$2,updated_at=clock_timestamp()
             FROM oe_access_reviews a WHERE a.id=$3 AND r.id=a.role_id AND r.revision=a.role_revision
                AND r.enabled AND a.deadline>clock_timestamp()
                AND (r.expires_at IS NULL OR r.expires_at>a.limit_until)"
        ).bind(matches!(input.decision,Outcome::Limit)).bind(actor.id).bind(id)
            .execute(&mut **tx).await.map_err(db)?;
        if changed.rows_affected() != 1 {
            return Ok(false);
        }
    }
    record_decision(
        site,
        tx,
        actor,
        term,
        event,
        json!({"id":id,"role_id":role,"revision":revision}),
    )
    .await?;
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM oe_access_reviews a
          JOIN oe_audit_retention t ON t.singleton AND NOT t.review_required AND t.stream_epoch=a.stream_epoch
          WHERE a.id=$1 AND a.deadline>clock_timestamp())",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db)
}

async fn withdraw(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Evidence>,
) -> Result<StatusCode> {
    cancel(&site, &headers, id, false, input).await
}

async fn withdraw_campaign(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Evidence>,
) -> Result<StatusCode> {
    cancel(&site, &headers, id, true, input).await
}

async fn cancel(
    site: &Official,
    headers: &HeaderMap,
    id: Uuid,
    campaign: bool,
    input: Evidence,
) -> Result<StatusCode> {
    let (mut tx, actor) = begin(site, headers).await?;
    reference(&input.reference)?;
    let participants: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT unnest(ARRAY[subject_id,reviewer_id]) FROM oe_access_reviews
         WHERE owner_id=$1 AND outcome IS NULL AND
               ((NOT $3 AND id=$2) OR ($3 AND campaign_id=$2))",
    )
    .bind(actor.id)
    .bind(id)
    .bind(campaign)
    .fetch_all(&mut *tx)
    .await
    .map_err(db)?;
    lock(&mut tx, &participants).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let denied = if campaign {
        "access_review.campaign_withdraw_denied"
    } else {
        "access_review.withdraw_denied"
    };
    if participants.is_empty() {
        return refuse(site, tx, &actor, &term, denied).await;
    }
    // Serialize with individual decisions. Never rewrite stale, expired or
    // completed items when withdrawing the rest of an immutable campaign.
    let changed: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE oe_access_reviews a SET outcome='withdrawn',decided_at=clock_timestamp(),
         decided_by=$1,evidence=$2 FROM oe_access_review_state v
         WHERE a.id=v.id AND a.owner_id=$1 AND a.outcome IS NULL AND a.deadline>clock_timestamp()
           AND ((NOT $4 AND a.id=$3) OR ($4 AND a.campaign_id=$3))
           AND a.license_id=$5 AND a.license_revision=$6 AND v.status IN ('scheduled','pending')
         RETURNING a.id",
    )
    .bind(actor.id)
    .bind(input.reference)
    .bind(id)
    .bind(campaign)
    .bind(term.license_id)
    .bind(i64::from(term.revision))
    .fetch_all(&mut *tx)
    .await
    .map_err(db)?;
    if changed.is_empty() {
        return refuse(site, tx, &actor, &term, denied).await;
    }
    // A deliberate withdrawal cannot silently reassign the same work later.
    cycles::stop_after_withdrawal(&mut tx, changed[0], actor.id).await?;
    let (event, detail) = if campaign {
        (
            "access_review.campaign_withdrawn",
            json!({"id":id,"items":changed}),
        )
    } else {
        ("access_review.withdrawn", json!({"id":id}))
    };
    record_decision(site, &mut tx, &actor, &term, event, detail).await?;
    tx.commit().await.map_err(db)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {
    grant: Grant,
    reference: String,
}

async fn suspend(
    State(site): State<Official>,
    headers: HeaderMap,
    Json(input): Json<Stop>,
) -> Result<StatusCode> {
    let (mut tx, actor) = begin(&site, &headers).await?;
    reference(&input.reference)?;
    let g = input.grant;
    lock(&mut tx, &[g.subject_id]).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let result=sqlx::query(
        "UPDATE local_roles r SET enabled=false,revision=r.revision+1,updated_by=$1,updated_at=clock_timestamp()
         FROM oe_reviewable_grants g WHERE r.id=g.id AND r.id=$2 AND r.revision=$3 AND g.subject_id=$4"
    ).bind(actor.id).bind(g.role_id).bind(g.revision).bind(g.subject_id).execute(&mut *tx).await.map_err(db)?;
    if result.rows_affected() != 1 {
        return refuse(
            &site,
            tx,
            &actor,
            &term,
            "access_review.emergency_suspend_denied",
        )
        .await;
    }
    record_decision(&site,&mut tx,&actor,&term,"access_review.emergency_suspended",
        json!({"role_id":g.role_id,"revision":g.revision,"subject":g.subject_id,"reference":input.reference})).await?;
    tx.commit().await.map_err(db)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Page {
    before: Option<i64>,
    after_role: Option<Uuid>,
    after_reviewer: Option<Uuid>,
    after_group: Option<Uuid>,
    after_seat: Option<Uuid>,
    after_group_role: Option<Uuid>,
    after_role_group: Option<Uuid>,
    campaign_id: Option<Uuid>,
    #[serde(default)]
    due_only: bool,
}

async fn admin_list(
    State(site): State<Official>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = begin(&site, &headers).await?;
    group_roles::prepare(&mut tx).await?;
    let mut roles: Vec<Value> = sqlx::query_scalar(
        "SELECT (to_jsonb(g)-'subject_revision') || jsonb_build_object('excluded_reviewers',ARRAY(
            SELECT linked.id FROM oe_review_accounts(g.subject_id) linked
            JOIN principals p ON p.id=linked.id AND p.enabled AND p.kind='employee'
            JOIN local_passkey_accounts k ON k.principal_id=p.id AND NOT k.suspended
            WHERE linked.id<>g.subject_id AND EXISTS(SELECT FROM local_passkeys WHERE principal_id=p.id)
            ORDER BY linked.id))
        FROM oe_reviewable_grants g
        WHERE ($1::uuid IS NULL OR id>$1) ORDER BY id LIMIT 51",
    )
    .bind(page.after_role)
    .fetch_all(&mut *tx)
    .await
    .map_err(db)?;
    let mut people: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',p.id,'name',p.name)
        FROM principals p JOIN local_passkey_accounts k ON k.principal_id=p.id AND NOT k.suspended
        WHERE p.enabled AND p.kind='employee' AND ($1::uuid IS NULL OR p.id>$1)
        AND EXISTS(SELECT FROM local_passkeys WHERE principal_id=p.id) ORDER BY p.id LIMIT 51",
    )
    .bind(page.after_reviewer)
    .fetch_all(&mut *tx)
    .await
    .map_err(db)?;
    let next_role = (roles.len() > 50).then(|| roles[49]["id"].clone());
    let next_reviewer = (people.len() > 50).then(|| people[49]["id"].clone());
    roles.truncate(50);
    people.truncate(50);
    let mut listed = list(&site, &mut tx, None, &page).await?;
    if let Some(id) = page.campaign_id {
        listed["schedule"] = cycles::details(&mut tx, id).await?;
        if listed["schedule"] == json!([]) {
            listed["schedule"] = group_requests::repeats::details(&mut tx, id).await?;
        }
    }
    listed["grants"] = json!(roles);
    group_requests::inventory(&mut tx, &page, &mut listed).await?;
    group_roles::inventory(&mut tx, &page, actor.id, &mut listed).await?;
    listed["reviewers"] = json!(people);
    listed["next_role"] = json!(next_role);
    listed["next_reviewer"] = json!(next_reviewer);
    listed["owner_id"] = json!(actor.id);
    finish(
        &site,
        tx,
        actor,
        "admin.access_reviews_inspected",
        json!({}),
    )
    .await?;
    Ok(private_json(listed))
}

async fn assigned(
    State(site): State<Official>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = reviewer(&site, &headers).await?;
    group_roles::prepare(&mut tx).await?;
    guard_bindings(&mut tx).await?;
    let mut listed = list(&site, &mut tx, Some(actor.id), &page).await?;
    let additional =
        page.before.is_none() && super::quarantine::has_offers(&site, &mut tx, actor.id).await?;
    if additional {
        listed["has_other_reviews"] = json!(true);
    }
    if additional || listed["items"].as_array().is_some_and(|a| !a.is_empty()) {
        finish(&site, tx, actor, "access_review.inspected", json!({})).await?;
    }
    Ok(private_json(listed))
}

async fn list(
    site: &Official,
    tx: &mut Tx<'_>,
    viewer: Option<Uuid>,
    page: &Page,
) -> Result<Value> {
    let term = site.licenses.require_in(tx).await.map_err(super::error)?;
    let mut rows: Vec<(i64, Value)> = sqlx::query_as(
        "SELECT seq,jsonb_build_object('id',id,'role_id',role_id,'revision',role_revision,
            'label',role_label,'permissions',permissions,'prior_expiry',prior_expiry,
            'subject_id',subject_id,'subject',subject,'owner_id',owner_id,'owner',owner,
            'reviewer_id',reviewer_id,'reviewer',reviewer,'purpose',purpose,'reference',reference,
            'deadline',deadline,'limit_until',limit_until,'opened_at',opened_at,
            'decided_at',decided_at,'decided_by',decided_by,'evidence',evidence,
            'campaign_id',campaign_id,'starts_at',starts_at,
            'remind_at',notice.remind_at,
            'reminder_due',coalesce(notice.remind_at<=clock_timestamp(),false),
            'status',CASE WHEN status IN ('pending','scheduled') AND (license_id<>$2 OR license_revision<>$3)
                THEN 'stale' ELSE status END)
        FROM oe_access_review_state v LEFT JOIN LATERAL (
            SELECT c.remind_at FROM oe_access_review_cycles c WHERE c.id=v.campaign_id
             AND v.status='pending' AND v.license_id=$2 AND v.license_revision=$3
        ) notice ON true
        WHERE ($1::uuid IS NULL OR (reviewer_id=$1
            AND status='pending' AND license_id=$2 AND license_revision=$3))
            AND ($4::bigint IS NULL OR seq<$4)
            AND ($5::uuid IS NULL OR campaign_id=$5)
            AND (NOT $6 OR notice.remind_at<=clock_timestamp()) ORDER BY seq DESC LIMIT 51",
    )
    .bind(viewer)
    .bind(term.license_id)
    .bind(i64::from(term.revision))
    .bind(page.before)
    .bind(page.campaign_id)
    .bind(page.due_only)
    .fetch_all(&mut **tx)
    .await
    .map_err(db)?;
    rows.extend(group_requests::items(tx, viewer, &term, page).await?);
    if !page.due_only && page.campaign_id.is_none() {
        rows.extend(group_roles::items(tx, viewer, &term, page.before).await?);
    }
    rows.sort_unstable_by_key(|row| std::cmp::Reverse(row.0));
    let next = (rows.len() > 50).then(|| rows[49].0);
    rows.truncate(50);
    Ok(
        json!({"items":rows.into_iter().map(|r|r.1).collect::<Vec<_>>(),"before":next,
        "checked_at":chrono::Utc::now(),"access_until":term.valid_until}),
    )
}
