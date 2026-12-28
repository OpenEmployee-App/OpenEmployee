//! A reviewer can offer one masked revision, never exempt an entire source.
use super::{
    Official,
    access_reviews::independent_employee,
    decision_term, private_json,
    reports::{self, Operator, Tx},
};
use crate::entitlement::Claims;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use openemployee_domain::{
    canonical_json,
    content::{DetectionMode, SourceRule, filter_sources},
    controls::CompanyControls,
    integrations::ModelProfile,
    sha256,
};
use openemployee_store::{Error, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool, types::Json as DbJson};
use uuid::Uuid;

mod files;
mod mail;
#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, StatusCode>;
const STALE: StatusCode = StatusCode::CONFLICT;
const MISSING: StatusCode = StatusCode::NOT_FOUND;
const INVALID: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;

fn db(_: sqlx::Error) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

pub(super) async fn install(pool: &PgPool) -> std::result::Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:schema',0))")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("quarantine.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("quarantine/mail.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("quarantine/files.sql"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

pub(super) fn routes() -> Router<Official> {
    Router::new()
        .merge(mail::routes())
        .merge(files::routes())
        .route("/api/v1/enterprise/quarantine", get(queue))
        .route("/api/v1/enterprise/quarantine/mine", get(mine))
        .route("/api/v1/enterprise/quarantine/{id}/decision", post(decide))
        .route(
            "/api/v1/enterprise/quarantine/{id}/withdraw",
            post(withdraw),
        )
        .route("/api/v1/enterprise/quarantine/{id}/preview", post(preview))
        .route("/api/v1/enterprise/quarantine/{id}/accept", post(accept))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    before: Option<i64>,
    #[serde(default)]
    history: bool,
}

async fn queue(
    State(site): State<Official>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = reports::begin(&site, &headers).await?;
    let rows = list(&site, &mut tx, None, page).await?;
    reports::finish(&site, tx, actor, "admin.quarantine_inspected", json!({})).await?;
    Ok(private_json(rows))
}

async fn mine(
    State(site): State<Official>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<impl IntoResponse> {
    if page.history {
        return Err(INVALID);
    }
    let (mut tx, actor, _) = independent_employee(&site, &headers).await?;
    let rows = list(&site, &mut tx, Some(actor.id), page).await?;
    reports::finish(&site, tx, actor, "quarantine.offers_inspected", json!({})).await?;
    Ok(private_json(rows))
}

pub(super) async fn has_offers(site: &Official, tx: &mut Tx<'_>, actor: Uuid) -> Result<bool> {
    let term = decision_term(&site.licenses, tx).await?;
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM oe_content_case_state
         WHERE requester_id=$1 AND status='offered' AND license_id=$2 AND license_revision=$3)
          OR EXISTS(SELECT FROM oe_mail_case_state
         WHERE reviewer_id=$1 AND status='offered' AND license_id=$2 AND license_revision=$3)
          OR EXISTS(SELECT FROM oe_file_case_state
         WHERE reviewer_id=$1 AND status='offered' AND license_id=$2 AND license_revision=$3)",
    )
    .bind(actor)
    .bind(term.license_id)
    .bind(i64::from(term.revision))
    .fetch_one(&mut **tx)
    .await
    .map_err(db)
}

async fn list(site: &Official, tx: &mut Tx<'_>, viewer: Option<Uuid>, page: Page) -> Result<Value> {
    let term = decision_term(&site.licenses, tx).await?;
    let mut rows: Vec<(i64, Value)> = sqlx::query_as(
        "WITH scoped AS (
           SELECT id,seq,seat_name,source,opened_at,status,task_revision,policy_revision,
             company_revision,rules_revision,decided_at,effective_expiry AS expires_at,released_at,withdrawn_at,
             requester_id,license_id,license_revision FROM oe_content_case_state
           UNION ALL
           SELECT id,seq,seat_name,'mail',opened_at,status,task_revision,policy_revision,
             company_revision,rules_revision,decided_at,expires_at,released_at,withdrawn_at,
             reviewer_id,license_id,license_revision FROM oe_mail_case_state
           UNION ALL
           SELECT id,seq,seat_name,'file',opened_at,status,task_revision,policy_revision,
             company_revision,rules_revision,decided_at,expires_at,released_at,withdrawn_at,
             reviewer_id,license_id,license_revision FROM oe_file_case_state
        ), cases AS (
           SELECT c.*, CASE WHEN c.status='offered' AND
              (c.license_id<>$1 OR c.license_revision<>$2) THEN 'stale' ELSE c.status END AS state
           FROM scoped c WHERE ($3::bigint IS NULL OR c.seq<$3)
        )
        SELECT seq,jsonb_build_object('id',id,'seat',seat_name,'source',source,'opened_at',opened_at,
            'status',state,'task_revision',task_revision,'policy_revision',policy_revision,
            'company_revision',company_revision,'rules_revision',rules_revision,
            'decided_at',decided_at,'expires_at',expires_at,'released_at',released_at,
            'withdrawn_at',withdrawn_at)
        FROM cases WHERE CASE WHEN $4::uuid IS NOT NULL THEN requester_id=$4 AND state='offered'
          WHEN $5 THEN state NOT IN ('pending','offered') ELSE state IN ('pending','offered') END
        ORDER BY seq DESC LIMIT 26",
    )
    .bind(term.license_id)
    .bind(i64::from(term.revision))
    .bind(page.before)
    .bind(viewer)
    .bind(page.history)
    .fetch_all(&mut **tx)
    .await
    .map_err(db)?;
    let before = (rows.len() > 25).then(|| rows[24].0);
    rows.truncate(25);
    Ok(
        json!({"items":rows.into_iter().map(|r|r.1).collect::<Vec<_>>(),"before":before,
        "checked_at":chrono::Utc::now(),"access_until":term.valid_until}),
    )
}

#[derive(FromRow)]
struct Case {
    source: String,
    connection_id: Option<Uuid>,
    task_id: Uuid,
    task_revision: i64,
    policy_revision: i64,
    rules_revision: i64,
    title: String,
    input: Value,
    rules: DbJson<Vec<SourceRule>>,
    model: DbJson<ModelProfile>,
    seat_id: Uuid,
    team_id: Uuid,
    mask_digest: Option<String>,
}

impl Case {
    fn confirmation(&self, masked: &Value) -> String {
        // Identical replacement text on a different task is a different review.
        let digest = sha256(&canonical_json(&json!([
            "masked-request.v1",
            self.task_id,
            self.task_revision,
            self.seat_id,
            self.policy_revision,
            self.rules_revision,
            masked
        ])));
        // Keep direct offers from an earlier version usable. A chat offer
        // additionally binds the transport and its exact connection.
        match self.connection_id {
            Some(connection) => sha256(&canonical_json(&json!([
                "masked-chat-request.v1",
                self.source,
                connection,
                digest
            ]))),
            None => digest,
        }
    }

    fn mask(&self) -> Result<Value> {
        let tag = self
            .connection_id
            .map(|id| format!("connection.{}", id.simple()));
        let mut sources = vec!["human.request"];
        sources.extend(tag.as_deref());
        if !self.model.available_to(self.team_id, self.seat_id)
            || sources.iter().any(|s| !self.model.data.permits(s))
        {
            return Err(STALE);
        }
        let mut rules = self.rules.0.clone();
        for rule in &mut rules {
            if rule.mode == DetectionMode::Block {
                rule.mode = DetectionMode::Redact;
            }
        }
        let mut title = json!(self.title);
        if !filter_sources(&mut title, &sources, &self.rules, &mut Vec::new())
            || title != self.title
            || filter_sources(
                &mut self.input.clone(),
                &sources,
                &self.rules,
                &mut Vec::new(),
            )
        {
            return Err(STALE);
        }
        // Redaction itself can produce another forbidden literal. Do not
        // assume a rewritten value passes the original, unchanged rules.
        let mut masked = self.input.clone();
        filter_sources(&mut masked, &sources, &rules, &mut Vec::new());
        let mut checked = masked.clone();
        if !filter_sources(&mut checked, &sources, &self.rules, &mut Vec::new())
            || checked != masked
            || masked == self.input
            || masked.get("source") != self.input.get("source")
            || masked["request"]
                .as_str()
                .is_none_or(|s| s.replace("[redacted]", "").trim().is_empty())
        {
            return Err(STALE);
        }
        Ok(masked)
    }
}

// Lock the seat before its task, as the executor and normal revision do.
// Re-read eligibility in a new statement after a competing transaction.
async fn checked(
    tx: &mut Tx<'_>,
    id: Uuid,
    viewer: Option<Uuid>,
    term: &Claims,
    expected: &str,
) -> Result<Case> {
    sqlx::query(
        "SELECT s.id FROM oe_content_cases q JOIN seats s ON s.id=q.seat_id
        WHERE q.id=$1 AND ($2::uuid IS NULL OR q.requester_id=$2) FOR UPDATE OF s",
    )
    .bind(id)
    .bind(viewer)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?
    .ok_or(MISSING)?;
    // Keep the offer itself free for withdrawal while a requester revision
    // or its audit projection is waiting. Serialize the decision in record().
    sqlx::query(
        "SELECT t.id FROM oe_content_cases q JOIN tasks t ON t.id=q.task_id
        WHERE q.id=$1 FOR UPDATE OF t",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db)?;
    let row:Case=sqlx::query_as(
        "SELECT c.source,c.connection_id,c.task_id,c.task_revision,c.policy_revision,c.rules_revision,c.mask_digest,
                c.seat_id,s.team_id,t.title,t.input,r.rules,m.profile AS model
         FROM oe_content_case_state c JOIN tasks t ON t.id=c.task_id JOIN seats s ON s.id=c.seat_id
         JOIN source_rule_sets r ON r.seat_id=s.id JOIN model_profiles m ON m.id=c.model_id
         JOIN principals h ON h.id=c.requester_id JOIN principals w ON w.id=s.principal_id
         JOIN oe_audit_retention a ON a.singleton AND a.stream_epoch=c.stream_epoch AND NOT a.review_required
         WHERE c.id=$1 AND c.status=$2 AND (c.decision IS NULL
            OR (c.license_id=$3 AND c.license_revision=$4 AND c.expires_at>clock_timestamp()
                AND EXISTS(SELECT FROM principals p WHERE p.id=c.decided_by AND p.enabled
                    AND p.kind='admin' AND p.identity_revision=c.reviewer_revision FOR SHARE)))
           AND c.company_revision=coalesce((SELECT max(revision) FROM company_control_versions),0)
           AND NOT EXISTS(SELECT FROM proposals WHERE task_id=t.id AND state IN ('dispatching','uncertain'))
         FOR SHARE OF m,r,h,w,a")
        .bind(id).bind(expected).bind(term.license_id).bind(i64::from(term.revision))
        .fetch_optional(&mut **tx).await.map_err(db)?.ok_or(STALE)?;
    let rules: Option<DbJson<CompanyControls>> = sqlx::query_scalar(
        "SELECT rules FROM company_control_versions ORDER BY revision DESC LIMIT 1",
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?;
    if rules.is_some_and(|r| {
        !r.allows_source("human.request")
            || row
                .connection_id
                .is_some_and(|id| !r.allows_source(&format!("connection.{}", id.simple())))
    }) {
        return Err(STALE);
    }
    if Store::request_connection_in(tx, row.task_id, row.seat_id)
        .await
        .map_err(|e| match e {
            Error::Denied | Error::NotFound => STALE,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        })?
        != row.connection_id
    {
        return Err(STALE);
    }
    Ok(row)
}

#[derive(FromRow)]
struct ReviewWindow {
    checked_at: chrono::DateTime<chrono::Utc>,
    expires_at: Option<chrono::DateTime<chrono::Utc>>,
}

async fn record(
    site: &Official,
    mut tx: Tx<'_>,
    actor: Operator,
    id: Uuid,
    event: &str,
) -> Result<ReviewWindow> {
    // Like mail and file withdrawal, this company decision must not wait
    // for the ordered task cursor held by an in-progress requester edit.
    sqlx::query(
        "INSERT INTO history(actor_id,task_id,event,detail)
         SELECT $1,CASE WHEN $2::text='quarantine.mask_withdrawn' THEN NULL ELSE task_id END,
             $2,jsonb_build_object('case',id,'task_revision',task_revision,
                'policy_revision',policy_revision,'rules_revision',rules_revision)
         FROM oe_content_cases WHERE id=$3 RETURNING seq",
    )
    .bind(actor.id)
    .bind(event)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(MISSING)?;
    // A withdrawal may have committed during either journal write. Acquire
    // the offer only now, then re-read the current scope in a new statement.
    sqlx::query("SELECT id FROM oe_content_cases WHERE id=$1 FOR NO KEY UPDATE")
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    if event == "quarantine.mask_accepted" {
        sqlx::query(
            "UPDATE oe_content_cases SET released_at=clock_timestamp() WHERE id=$1
             AND decision='offer_mask' AND released_at IS NULL AND withdrawn_at IS NULL RETURNING id",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or(STALE)?;
    }
    // A group editor may have removed and reinstated the last route during
    // the audit wait. Fence further edits before reading the persisted cutoff.
    if event != "quarantine.mask_withdrawn"
        && !sqlx::query_scalar::<_, bool>(
            "SELECT s.company_requests OR EXISTS(SELECT FROM request_allowlist
            WHERE seat_id=c.seat_id AND principal_id=c.requester_id)
            OR pg_try_advisory_xact_lock_shared(hashtextextended('oe:local-access',0))
         FROM oe_content_cases c JOIN seats s ON s.id=c.seat_id WHERE c.id=$1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?
    {
        return Err(STALE);
    }
    reports::check_session(&mut tx, &actor).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    // A directory can shorten the remaining grant during the audit wait.
    // Return the same cutoff and database clock used for the final check.
    let window: ReviewWindow = sqlx::query_as(
        "SELECT clock_timestamp() AS checked_at,least(c.expires_at,e.ended_at) AS expires_at
        FROM oe_content_cases c JOIN oe_audit_retention a
        ON a.singleton AND a.stream_epoch=c.stream_epoch AND NOT a.review_required
        LEFT JOIN oe_content_request_ended e ON e.case_id=c.id
        JOIN seats s ON s.id=c.seat_id
        JOIN source_rule_sets r ON r.seat_id=s.id
        WHERE c.id=$1 AND c.license_id=$2 AND c.license_revision=$3
          AND c.company_revision=coalesce((SELECT max(revision) FROM company_control_versions),0)
          AND c.policy_revision=s.policy_revision AND c.rules_revision=r.revision
          AND (c.withdrawn_at IS NOT NULL)=($4='quarantine.mask_withdrawn')
          AND (e.ended_at IS NULL OR e.ended_at>clock_timestamp())
          AND (s.company_requests OR seat_request_granted(s.id,c.requester_id))
          AND (c.expires_at IS NULL OR c.expires_at>clock_timestamp())",
    )
    .bind(id)
    .bind(term.license_id)
    .bind(i64::from(term.revision))
    .bind(event)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(STALE)?;
    if window
        .expires_at
        .is_some_and(|end| end <= window.checked_at)
    {
        return Err(STALE);
    }
    tx.commit().await.map_err(db)?;
    Ok(window)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Decision {
    KeepBlocked,
    OfferMask { minutes: i32 },
}

async fn decide(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(decision): Json<Decision>,
) -> Result<StatusCode> {
    let (mut tx, actor) = reports::begin(&site, &headers).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let case = checked(&mut tx, id, None, &term, "pending").await?;
    let (outcome, event, minutes, digest) = match decision {
        Decision::KeepBlocked => ("keep_blocked", "quarantine.kept_blocked", None, None),
        Decision::OfferMask { minutes } if (1..=30).contains(&minutes) => {
            let digest = case.confirmation(&case.mask()?);
            (
                "offer_mask",
                "quarantine.mask_offered",
                Some(minutes),
                Some(digest),
            )
        }
        _ => return Err(INVALID),
    };
    sqlx::query(
        "UPDATE oe_content_cases q SET decision=$2,decided_at=clock_timestamp(),
        decided_by=p.id,reviewer_revision=p.identity_revision,license_id=$4,license_revision=$5,
        expires_at=CASE WHEN $6::int IS NOT NULL
          THEN least($7,clock_timestamp()+make_interval(mins=>$6),
              (SELECT ended_at FROM oe_content_request_ended e WHERE e.case_id=q.id)) END,mask_digest=$8
        FROM principals p WHERE q.id=$1 AND p.id=$3 AND p.enabled AND p.kind='admin'
          AND q.decision IS NULL AND p.id<>q.requester_id RETURNING q.id",
    )
    .bind(id)
    .bind(outcome)
    .bind(actor.id)
    .bind(term.license_id)
    .bind(i64::from(term.revision))
    .bind(minutes)
    .bind(term.valid_until)
    .bind(digest)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(STALE)?;
    record(&site, tx, actor, id, event).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

async fn withdraw(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(_): Json<Empty>,
) -> Result<StatusCode> {
    let (mut tx, actor) = reports::begin(&site, &headers).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    sqlx::query(
        "UPDATE oe_content_cases q SET withdrawn_at=clock_timestamp()
         FROM oe_content_case_state c WHERE q.id=$1 AND c.id=q.id AND c.status='offered'
           AND q.license_id=$2 AND q.license_revision=$3 AND q.withdrawn_at IS NULL
           AND q.released_at IS NULL RETURNING q.id",
    )
    .bind(id)
    .bind(term.license_id)
    .bind(i64::from(term.revision))
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(STALE)?;
    record(&site, tx, actor, id, "quarantine.mask_withdrawn").await?;
    Ok(StatusCode::NO_CONTENT)
}

fn proposal(case: &Case) -> Result<(Value, String)> {
    let replacement = case.mask()?;
    let digest = case.confirmation(&replacement);
    if case.mask_digest.as_ref() != Some(&digest) {
        return Err(STALE);
    }
    Ok((replacement, digest))
}

async fn preview(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(_): Json<Empty>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor, _) = independent_employee(&site, &headers).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let case = checked(&mut tx, id, Some(actor.id), &term, "offered").await?;
    let (masked, digest) = proposal(&case)?;
    let window = record(&site, tx, actor, id, "quarantine.mask_previewed").await?;
    let response = json!({"task_id":case.task_id,"task_revision":case.task_revision,
        "request":masked["request"],"digest":digest,"expires_at":window.expires_at,
        "checked_at":window.checked_at});
    Ok(private_json(response))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirm {
    digest: String,
    task_revision: i64,
}

async fn accept(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Confirm>,
) -> Result<StatusCode> {
    let (mut tx, actor, human) = independent_employee(&site, &headers).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let case = checked(&mut tx, id, Some(actor.id), &term, "offered").await?;
    let (masked, digest) = proposal(&case)?;
    if digest != input.digest || case.task_revision != input.task_revision {
        return Err(STALE);
    }
    // The original requester, not the administrator, owns this revision.
    // No model, source, spend or action authorization is issued here.
    Store::revise_in(
        &mut tx,
        &human,
        case.task_id,
        case.task_revision,
        &case.title,
        masked,
    )
    .await
    .map_err(|e| match e {
        Error::Denied | Error::NotFound => MISSING,
        Error::Conflict(_) | Error::Invalid(_) => STALE,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    })?;
    record(&site, tx, actor, id, "quarantine.mask_accepted").await?;
    Ok(StatusCode::NO_CONTENT)
}
