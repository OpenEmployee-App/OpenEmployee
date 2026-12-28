//! Scheduled aggregate supervision reports. The shared database owns cadence,
//! threshold state and delivery attempts; replicas only hold short reservations.
use super::{Official, error};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    routing::get,
};
use chrono::{DateTime, Datelike, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool, types::Json as DbJson};
use uuid::Uuid;

#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, StatusCode>;
fn db(_: sqlx::Error) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

pub(super) async fn install(pool: &PgPool) -> std::result::Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:schema',0))")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("reports.sql"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

#[derive(Serialize, Deserialize, FromRow, Debug)]
struct Rule {
    id: Uuid,
    team_id: Option<Uuid>,
    enabled: bool,
    revision: i64,
    minute_utc: i32,
    weekday: Option<i32>,
    overdue: Option<i32>,
    approvals: Option<i32>,
    uncertain: Option<i32>,
    destination: Option<Uuid>,
    next_report: DateTime<Utc>,
    last_check: Option<DateTime<Utc>>,
    active: Vec<String>,
}

// Explicit projection: adding metrics to the Work Desk never broadens a send.
#[derive(Serialize, Deserialize, Debug)]
struct Counts {
    overdue: i64,
    approvals: i64,
    uncertain: i64,
}

impl Rule {
    fn alerts(&self, c: &Counts) -> Vec<String> {
        [
            ("overdue", self.overdue, c.overdue),
            ("approvals", self.approvals, c.approvals),
            ("uncertain", self.uncertain, c.uncertain),
        ]
        .into_iter()
        .filter(|(_, limit, n)| limit.is_some_and(|v| *n >= i64::from(v)))
        .map(|(name, _, _)| name.to_owned())
        .collect()
    }
}

fn next(now: DateTime<Utc>, minute: i32, weekday: Option<i32>) -> DateTime<Utc> {
    let mut at = now.date_naive().and_time(chrono::NaiveTime::MIN).and_utc()
        + Duration::minutes(minute.into());
    if at <= now {
        at += Duration::days(1);
    }
    if let Some(day) = weekday {
        let skip = (day - at.weekday().number_from_monday() as i32).rem_euclid(7);
        at += Duration::days(skip.into());
    }
    at
}

async fn sample(site: &Official) -> Result<bool> {
    let mut tx = site.core.postgres().begin().await.map_err(db)?;
    let Some(rule): Option<Rule> = sqlx::query_as(
        "SELECT s.* FROM oe_supervision_schedules s
        JOIN principals p ON p.id=s.owner_id AND p.enabled AND p.kind='admin'
        WHERE s.enabled AND s.next_check<=clock_timestamp()
        ORDER BY s.next_check,s.id LIMIT 1 FOR UPDATE OF s SKIP LOCKED",
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    else {
        return Ok(false);
    };
    site.licenses.require_in(&mut tx).await.map_err(error)?;
    // LIMIT 0 keeps the source query identical to the dashboard's counters
    // without reading a page of seat names into the report.
    let snapshot: Value = sqlx::query_scalar(include_str!("../supervision.sql"))
        .bind(rule.team_id)
        .bind(None::<Uuid>)
        .bind(false)
        .bind(0_i64)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    let counts: Counts = serde_json::from_value(snapshot["totals"].clone())
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let observed: DateTime<Utc> = serde_json::from_value(snapshot["as_of"].clone())
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let active = rule.alerts(&counts);
    let raised: Vec<_> = active
        .iter()
        .filter(|n| !rule.active.contains(n))
        .cloned()
        .collect();
    let cleared: Vec<_> = rule
        .active
        .iter()
        .filter(|n| !active.contains(n))
        .cloned()
        .collect();
    let due = rule.next_report <= observed;
    let period = Duration::days(if rule.weekday.is_some() { 7 } else { 1 });
    let mut next_report = rule.next_report;
    if rule.last_check.is_none() || due || !raised.is_empty() || !cleared.is_empty() {
        let intervals = if due {
            next_report = next(observed, rule.minute_utc, rule.weekday);
            (observed - rule.next_report).num_seconds() / period.num_seconds() + 1
        } else {
            0
        };
        sqlx::query("INSERT INTO oe_supervision_reports(
          schedule,revision,observed_at,scheduled_for,intervals,counts,raised,cleared,destination,state)
          VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,CASE WHEN $9::uuid IS NULL THEN 'local' ELSE 'pending' END)")
            .bind(rule.id).bind(rule.revision).bind(observed).bind(due.then_some(rule.next_report))
            .bind(intervals).bind(DbJson(counts)).bind(raised).bind(cleared).bind(rule.destination)
            .execute(&mut *tx).await.map_err(db)?;
    }
    let alerts = rule.overdue.is_some() || rule.approvals.is_some() || rule.uncertain.is_some();
    let next_check = if alerts {
        next_report.min(observed + Duration::minutes(1))
    } else {
        next_report
    };
    sqlx::query(
        "UPDATE oe_supervision_schedules SET next_report=$2,last_check=$3,
                next_check=$4,active=$5 WHERE id=$1",
    )
    .bind(rule.id)
    .bind(next_report)
    .bind(observed)
    .bind(next_check)
    .bind(active)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    site.licenses.require_in(&mut tx).await.map_err(error)?;
    tx.commit().await.map_err(db)?;
    Ok(true)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    revision: i64,
    enabled: bool,
    minute_utc: i32,
    weekday: Option<i32>,
    overdue: Option<i32>,
    approvals: Option<i32>,
    uncertain: Option<i32>,
    destination: Option<Uuid>,
}

pub(super) type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;

pub(crate) struct Operator {
    pub id: Uuid,
    pub session: Uuid,
}

pub(super) async fn begin(site: &Official, headers: &HeaderMap) -> Result<(Tx<'static>, Operator)> {
    let (mut tx, operator) = lock_admin(site, headers).await?;
    site.licenses.require_in(&mut tx).await.map_err(error)?;
    Ok((tx, operator))
}

// A local administrator must still be able to withdraw a registration after lapse.
pub(super) async fn lock_admin(
    site: &Official,
    headers: &HeaderMap,
) -> Result<(Tx<'static>, Operator)> {
    lock_admin_session(&site.core, headers).await
}

pub(crate) async fn lock_admin_session(
    core: &openemployee_store::Store,
    headers: &HeaderMap,
) -> Result<(Tx<'static>, Operator)> {
    let (tx, operator, _, admin) = lock_human_session(core, headers).await?;
    if !admin {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok((tx, operator))
}

// A verified employee can be the subject of a refusal, never an administrator
// by virtue of a valid session. Check the role under the same locks.
pub(crate) async fn lock_human_session(
    core: &openemployee_store::Store,
    headers: &HeaderMap,
) -> Result<(Tx<'static>, Operator, openemployee_store::Human, bool)> {
    use sha2::{Digest, Sha256};
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let operator = core
        .authenticate(token)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let mut tx = core.postgres().begin().await.map_err(db)?;
    let (session,admin) = sqlx::query_as(
        "SELECT s.session_id,p.kind='admin' FROM principals p JOIN sessions s ON s.principal_id=p.id
        WHERE p.id=$1 AND p.kind IN ('admin','employee') AND p.enabled AND s.digest=$2
        AND s.revoked_at IS NULL AND s.expires_at>clock_timestamp() AND local_session_eligible(s)
        FOR SHARE OF p,s",
    )
    .bind(operator.id())
    .bind(Sha256::digest(token.as_bytes()).to_vec())
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(StatusCode::UNAUTHORIZED)?;
    Ok((
        tx,
        Operator {
            id: operator.id(),
            session,
        },
        operator,
        admin,
    ))
}

pub(super) async fn finish(
    site: &Official,
    mut tx: Tx<'_>,
    actor: Operator,
    event: &str,
    details: Value,
) -> Result<()> {
    sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,$2,$3)")
        .bind(actor.id)
        .bind(event)
        .bind(details)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    check_session(&mut tx, &actor).await?;
    site.licenses.require_in(&mut tx).await.map_err(error)?;
    tx.commit().await.map_err(db)
}

// Shared locks fence withdrawal, but a long export can outlive its proof.
pub(crate) async fn check_session(tx: &mut Tx<'_>, actor: &Operator) -> Result<()> {
    sqlx::query("SELECT 1 FROM sessions s WHERE s.session_id=$1 AND s.principal_id=$2
                 AND s.revoked_at IS NULL AND s.expires_at>clock_timestamp() AND local_session_eligible(s)")
        .bind(actor.session).bind(actor.id).fetch_optional(&mut **tx)
        .await.map_err(db)?.ok_or(StatusCode::UNAUTHORIZED)?;
    Ok(())
}

fn scope(value: &str) -> Result<Option<Uuid>> {
    if value == "company" {
        Ok(None)
    } else {
        Uuid::parse_str(value)
            .map(Some)
            .map_err(|_| StatusCode::BAD_REQUEST)
    }
}

async fn save(
    State(site): State<Official>,
    axum::Extension(sharing): axum::Extension<Sharing>,
    headers: HeaderMap,
    Path(selected): Path<String>,
    Json(input): Json<Save>,
) -> Result<impl axum::response::IntoResponse> {
    let team = scope(&selected)?;
    let (mut tx, actor) = begin(&site, &headers).await?;
    if !(0..1440).contains(&input.minute_utc)
        || input.weekday.is_some_and(|v| !(1..=7).contains(&v))
        || [input.approvals, input.overdue, input.uncertain]
            .into_iter()
            .flatten()
            .any(|v| !(1..=1000000).contains(&v))
        || input.revision < 0
        || (input.revision == 0 && !input.enabled)
    {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    if let Some(t) = team {
        sqlx::query("SELECT 1 FROM teams WHERE id=$1 FOR SHARE")
            .bind(t)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?
            .ok_or(StatusCode::NOT_FOUND)?;
    }
    if let Some(d) = input.destination.filter(|_| input.enabled) {
        if !sharing.0 {
            return Err(StatusCode::CONFLICT);
        }
        sqlx::query("SELECT 1 FROM oe_audit_destinations WHERE id=$1 AND enabled FOR SHARE")
            .bind(d)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?
            .ok_or(StatusCode::CONFLICT)?;
    }
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    let at = next(now, input.minute_utc, input.weekday);
    if input.revision > 0 {
        // Only this authenticated edit can attribute a withheld copy to a
        // person. A restore or a receiver shutdown also pauses schedules.
        sqlx::query("SELECT set_config('openemployee.supervision_editor',$1,true)")
            .bind(actor.id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
    }
    let sql = if input.revision == 0 {
        "INSERT INTO oe_supervision_schedules
        (team_id,owner_id,enabled,minute_utc,weekday,overdue,approvals,uncertain,destination,next_report,revision)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11+1) ON CONFLICT DO NOTHING RETURNING *"
    } else {
        "UPDATE oe_supervision_schedules SET owner_id=$2,enabled=$3,minute_utc=$4,weekday=$5,overdue=$6,
         approvals=$7,uncertain=$8,destination=$9,next_report=$10,revision=revision+1,
         next_check=clock_timestamp(),last_check=NULL,active='{}'
         WHERE team_id IS NOT DISTINCT FROM $1 AND revision=$11 RETURNING *"
    };
    let record: Rule = sqlx::query_as(sql)
        .bind(team)
        .bind(actor.id)
        .bind(input.enabled)
        .bind(input.minute_utc)
        .bind(input.weekday)
        .bind(input.overdue)
        .bind(input.approvals)
        .bind(input.uncertain)
        .bind(input.destination)
        .bind(at)
        .bind(input.revision)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or(StatusCode::CONFLICT)?;
    finish(
        &site,
        tx,
        actor,
        "supervision.schedule_changed",
        json!(record),
    )
    .await?;
    Ok(super::private_json(record))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    before: Option<i64>,
}

async fn read(
    State(site): State<Official>,
    axum::Extension(sharing): axum::Extension<Sharing>,
    headers: HeaderMap,
    Path(selected): Path<String>,
    Query(page): Query<Page>,
) -> Result<impl axum::response::IntoResponse> {
    let team = scope(&selected)?;
    let (mut tx, actor) = begin(&site, &headers).await?;
    let record: Option<Rule> = sqlx::query_as(
        "SELECT * FROM oe_supervision_schedules
        WHERE team_id IS NOT DISTINCT FROM $1",
    )
    .bind(team)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?;
    let mut rows:Vec<(i64,Value)>=sqlx::query_as("SELECT seq,jsonb_build_object(
          'id',id,'revision',revision,'observed_at',observed_at,'scheduled_for',scheduled_for,
          'intervals',intervals,'counts',counts,'raised',raised,'cleared',cleared,
          'state',state,'attempts',attempts,'next_attempt',CASE WHEN state='pending' THEN next_attempt END,
          'last_result',last_result,'accepted_at',accepted_at,'destination',destination)
        FROM oe_supervision_reports WHERE schedule=$1 AND ($2::bigint IS NULL OR seq<$2)
        ORDER BY seq DESC LIMIT 21")
        .bind(record.as_ref().map(|r|r.id)).bind(page.before).fetch_all(&mut *tx).await.map_err(db)?;
    let before = (rows.len() > 20).then(|| rows[19].0);
    let reports: Vec<_> = rows.drain(..).take(20).map(|r| r.1).collect();
    finish(
        &site,
        tx,
        actor,
        "admin.supervision_reports_inspected",
        json!({"team":team,"before":page.before}),
    )
    .await?;
    Ok(super::private_json(
        json!({"rule":record,"reports":reports,"next_before":before,"can_send":sharing.0}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    after: Option<Uuid>,
}

async fn teams(
    State(site): State<Official>,
    headers: HeaderMap,
    Query(q): Query<Selection>,
) -> Result<impl axum::response::IntoResponse> {
    let (mut tx, actor) = begin(&site, &headers).await?;
    let mut choices: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id,label FROM teams WHERE $1::uuid IS NULL OR id>$1 ORDER BY id LIMIT 51",
    )
    .bind(q.after)
    .fetch_all(&mut *tx)
    .await
    .map_err(db)?;
    let after = (choices.len() > 50).then(|| choices[49].0);
    let items: Vec<_> = choices
        .drain(..)
        .take(50)
        .map(|(id, label)| json!({"id":id,"label":label}))
        .collect();
    finish(
        &site,
        tx,
        actor,
        "admin.supervision_scopes_inspected",
        json!({"after":q.after}),
    )
    .await?;
    Ok(super::private_json(
        json!({"items":items,"next_after":after}),
    ))
}

#[derive(Clone, Copy)]
struct Sharing(bool);

pub(super) fn routes(can_send: bool) -> Router<Official> {
    Router::new()
        .route("/api/v1/enterprise/supervision/reports/teams", get(teams))
        .route(
            "/api/v1/enterprise/supervision/reports/{scope}",
            get(read).put(save),
        )
        .layer(axum::Extension(Sharing(can_send)))
}

pub(super) struct Workers(Vec<tokio::task::JoinHandle<()>>);
impl Drop for Workers {
    fn drop(&mut self) {
        for task in &self.0 {
            task.abort();
        }
    }
}

pub(super) fn start(
    site: Official,
    delivery: crate::delivery::Delivery,
    key: Option<std::sync::Arc<openemployee_store::Keyring>>,
) -> std::sync::Arc<Workers> {
    let mut workers = Workers(Vec::new());
    workers
        .0
        .push(tokio::spawn(super::retention::run(site.clone())));
    workers
        .0
        .push(tokio::spawn(super::access_reviews::run(site.clone())));
    workers.0.push(tokio::spawn(async move {
        loop {
            for _ in 0..64 {
                match sample(&site).await {
                    Ok(true) => (),
                    Ok(false) | Err(StatusCode::PAYMENT_REQUIRED) => break,
                    Err(_) => {
                        eprintln!("OpenEmployee: supervision check could not complete");
                        break;
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        }
    }));
    if let Some(key) = key {
        workers.0.push(tokio::spawn(async move {
            loop {
                let sent = delivery.report_step(&key).await;
                let wait = match sent {
                    Ok(true) => 50,
                    Ok(false) => 5000,
                    Err(e) => {
                        if !e.is::<crate::licenses::Error>() {
                            eprintln!("OpenEmployee: check supervision receiver settings");
                        }
                        30000
                    }
                };
                tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
            }
        }));
    }
    std::sync::Arc::new(workers)
}
