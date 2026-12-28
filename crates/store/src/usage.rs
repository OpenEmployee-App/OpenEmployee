use crate::{
    Error, Human, Store, TeamView,
    work::{Tx, current_human, log},
};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

mod task;
pub use task::TaskUsage;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct UsageQuery {
    pub team: Option<Uuid>,
    pub seat: Option<Uuid>,
    pub profile: Option<Uuid>,
    pub attribution: Option<String>,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub purpose: Option<String>,
    pub cost: Option<String>,
    pub missing: Option<String>,
    #[serde(default)]
    pub over: bool,
    #[serde(default)]
    pub failed: bool,
    #[serde(default)]
    pub statement: bool,
    #[serde(default)]
    pub lines: bool,
    #[serde(default)]
    pub export: bool,
    pub before: Option<Uuid>,
    pub request: Option<Uuid>,
}

#[derive(Serialize, FromRow)]
struct Bucket {
    dimension: String,
    key: Option<String>,
    calls: i64,
    pending: i64,
    failed: i64,
    metered: i64,
    input_tokens: i64,
    output_tokens: i64,
    cached_tokens: i64,
    reasoning_tokens: i64,
    estimated_calls: i64,
    reported_calls: i64,
    free_calls: i64,
    unpriced: i64,
    reported_nanos: i64,
    estimated_nanos: i64,
    over_ceiling: i64,
    excess_nanos: i64,
    p95_ms: Option<i64>,
    finished_unpriced: i64,
    finished_unmetered: i64,
    #[serde(skip)]
    reserved_micros: String,
    #[serde(skip)]
    pending_reserved_micros: String,
    #[serde(skip)]
    unpriced_reserved_micros: String,
    #[serde(skip)]
    recent: Option<Json<Vec<Recent>>>,
}

impl Bucket {
    // Reservation ceilings cover dispatched calls in the selected period.
    // Today's budget also includes reservations that never became calls.
    fn coverage(&self) -> Value {
        json!({
            "reserved_micros": self.reserved_micros,
            "pending_reserved_micros": self.pending_reserved_micros,
            "unpriced_reserved_micros": self.unpriced_reserved_micros,
            "finished_unpriced": self.finished_unpriced,
            "finished_unmetered": self.finished_unmetered,
        })
    }
}

#[derive(Serialize, FromRow)]
struct Worker {
    id: Uuid,
    name: String,
    paused: bool,
    mode: String,
    role: String,
    daily_ceiling: Option<i64>,
    priority_reserve: Option<i64>,
    reserve_priority: Option<i16>,
    reserved_today: i64,
}

#[derive(Serialize, FromRow)]
struct Profile {
    id: Uuid,
    label: String,
    model: String,
    enabled: bool,
    max_call_micros: Option<i64>,
}

#[derive(Deserialize, Serialize, FromRow)]
struct Recent {
    id: Uuid,
    started_at: DateTime<Utc>,
    profile_id: Uuid,
    seat_id: Option<Uuid>,
    task_id: Option<Uuid>,
    purpose: String,
    status: String,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    cached_tokens: Option<i64>,
    reasoning_tokens: Option<i64>,
    latency_ms: Option<i64>,
    #[serde(serialize_with = "task::nanos")]
    cost_nanos: Option<i64>,
    cost_source: Option<String>,
    reserved_micros: i64,
    excess_nanos: Option<i64>,
}

#[derive(FromRow)]
struct RequestDetail {
    #[sqlx(flatten)]
    call: Recent,
    day: NaiveDate,
    finished_at: Option<DateTime<Utc>>,
    rate_id: Option<i64>,
    rates: Option<Json<crate::ModelRates>>,
}

async fn today(tx: &mut Tx<'_>) -> Result<NaiveDate, Error> {
    Ok(
        sqlx::query_scalar("SELECT (statement_timestamp() AT TIME ZONE 'UTC')::date")
            .fetch_one(&mut **tx)
            .await?,
    )
}

impl Store {
    pub async fn usage_scopes(&self, human: &Human) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let auth = crate::local_access::access(&mut tx, human).await?;
        let admin = auth.admin;
        let teams:Vec<TeamView>=sqlx::query_as(
            "SELECT t.id,t.label FROM teams t WHERE $1 OR EXISTS(
                SELECT 1 FROM memberships m WHERE m.team_id=t.id AND m.principal_id=$2 AND m.role='owner')
             ORDER BY t.label,t.id"
        ).bind(admin).bind(human.id()).fetch_all(&mut *tx).await?;
        let pull_reviews = admin
            || !teams.is_empty()
            || sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM memberships WHERE principal_id=$1 AND role='reviewer')",
            )
            .bind(human.id())
            .fetch_one(&mut *tx)
            .await?;
        let day = today(&mut tx).await?;
        tx.commit().await?;
        Ok(json!({"admin":admin,"teams":teams,"today":day,
            "pull_reviews":pull_reviews,
            "company_usage":auth.permits(crate::local_access::Permission::ViewUsage),
            "manage_rates":auth.permits(crate::local_access::Permission::ManageRates),
            "local_tools":!auth.allowed.is_empty() || !teams.is_empty()}))
    }

    pub async fn usage_report(&self, human: &Human, query: UsageQuery) -> Result<Value, Error> {
        let mut tx = self
            .pool
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        let access = crate::local_access::access(&mut tx, human).await?;
        let admin = access.admin;
        match query.team {
            None if query.seat.is_some() => return Err(Error::Denied),
            Some(team) => {
                let granted=sqlx::query_scalar::<_,Uuid>(
                    "SELECT team_id FROM memberships WHERE principal_id=$1 AND team_id=$2 AND role='owner' FOR SHARE")
                    .bind(human.id()).bind(team).fetch_optional(&mut *tx).await?;
                if !admin && granted.is_none() {
                    return Err(Error::Denied);
                }
            }
            None if !access.permits(crate::local_access::Permission::ViewUsage) => {
                return Err(Error::Denied);
            }
            None => {}
        }
        let day = today(&mut tx).await?;
        let to = query.to.unwrap_or(day);
        let from = query.from.unwrap_or(
            to.checked_sub_days(chrono::Days::new(6))
                .ok_or(Error::Invalid("date"))?,
        );
        if from > to
            || (query.request.is_some() && query.before.is_some())
            || (query.export
                && (query.statement
                    || query.lines
                    || query.from.is_none()
                    || query.to.is_none()
                    || query.before.is_some()
                    || query.request.is_some()))
            || (query.lines && !query.statement)
            || (query.statement
                && (query.profile.is_none()
                    || query.from.is_none()
                    || query.to.is_none()
                    || query.seat.is_some()
                    || query.purpose.is_some()
                    || query.cost.is_some()
                    || query.attribution.is_some()
                    || query.missing.is_some()
                    || query.over
                    || query.failed
                    || query.before.is_some()
                    || query.request.is_some()))
            || query.attribution.as_deref().is_some_and(|owner| {
                !matches!(owner, "worker" | "shared") || (owner == "shared" && query.seat.is_some())
            })
            || to > day
            || (to - from).num_days() > 89
            || query
                .cost
                .as_deref()
                .is_some_and(|s| !matches!(s, "reported" | "estimate" | "free" | "unknown"))
            || query
                .missing
                .as_deref()
                .is_some_and(|s| !matches!(s, "price" | "tokens" | "pending"))
            || query.purpose.as_deref().is_some_and(|s| {
                !matches!(
                    s,
                    "task"
                        | "vision"
                        | "document"
                        | "probe"
                        | "replay"
                        | "knowledge"
                        | "ingestion"
                        | "gateway"
                        | "assistant"
                        | "media_query"
                        | "media_index"
                        | "onboarding"
                        | "study"
                        | "indexing"
                        | "embedding"
                        | "rerank"
                        | "worker_embedding"
                        | "worker_rerank"
                        | "security_review"
                )
            })
        {
            return Err(Error::Invalid("usage filters"));
        }
        if let Some(id) = query.request {
            use crate::local_access::Permission;
            let show_rates = access.permits(Permission::ManageRates);
            let detail=sqlx::query_as::<_,RequestDetail>(concat!(
                include_str!("usage_scope.sql"),
                "SELECT c.id,c.started_at,c.finished_at,c.day,c.profile_id,c.status,c.purpose,c.latency_ms,
                 c.input_tokens,c.output_tokens,c.cached_tokens,c.reasoning_tokens,c.cost_nanos,c.cost_source,
                 c.reserved_micros,c.excess_nanos,c.seat AS seat_id,c.scoped_task AS task_id,
                 rv.id AS rate_id,rv.rates
                 FROM calls c LEFT JOIN model_rate_versions rv ON $13::boolean AND c.cost_source='estimate'
                   AND rv.id=c.rate_id AND rv.profile_id=c.profile_id
                 WHERE c.id=$12"))
                .bind(from).bind(to).bind(query.team).bind(query.seat).bind(query.profile)
                .bind(&query.purpose).bind(&query.cost).bind(query.over).bind(query.failed).bind(&query.missing)
                .bind(&query.attribution).bind(id).bind(show_rates).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
            let current = crate::local_access::access(&mut tx, human).await?;
            if query.team.is_none() && !current.permits(Permission::ViewUsage) {
                return Err(Error::Denied);
            }
            let mut result = json!({"team":query.team,"request":detail.call,"day":detail.day,"finished_at":detail.finished_at});
            if show_rates
                && current.permits(Permission::ManageRates)
                && let (Some(version), Some(Json(rates))) = (detail.rate_id, detail.rates)
            {
                result["dispatch_rates"] = json!({"revision":version.to_string(),"rates":rates});
            }
            if admin {
                log(
                    &mut tx,
                    human.id(),
                    None,
                    "usage.inspected",
                    json!({"team":query.team,"request":id}),
                )
                .await?;
            }
            tx.commit().await?;
            return Ok(result);
        }
        let workers: Vec<Worker> = if let Some(team) = query.team {
            sqlx::query_as(
                "SELECT s.id,s.name,s.mode,s.role,s.paused,b.daily_ceiling,b.priority_reserve,b.reserve_priority,
                 COALESCE(r.amount,0)::bigint AS reserved_today FROM seats s
                 LEFT JOIN seat_spend b ON b.seat_id=s.id
                 LEFT JOIN (SELECT seat_id,sum(ceiling_micros) AS amount FROM worker_model_reservations
                     WHERE day=$2 GROUP BY seat_id) r ON r.seat_id=s.id
                 WHERE s.team_id=$1 AND s.mode<>'replay' ORDER BY s.name,s.id")
                .bind(team).bind(day).fetch_all(&mut *tx).await?
        } else {
            vec![]
        };
        if query
            .seat
            .is_some_and(|id| !workers.iter().any(|w| w.id == id))
        {
            return Err(Error::NotFound);
        }
        let profiles:Vec<Profile>=sqlx::query_as(
            "SELECT p.id,p.profile->>'label' AS label,p.profile->>'model' AS model,p.enabled,
                 (p.profile->>'max_call_micros')::bigint AS max_call_micros FROM model_profiles p
             WHERE $1::uuid IS NULL OR p.id IN (
                SELECT r.profile_id FROM model_reservations r JOIN seats s ON s.id=r.seat_id
                    WHERE s.team_id=$1 AND r.day BETWEEN $2 AND $3
                UNION SELECT profile_id FROM processing_reservations WHERE team_id=$1 AND day BETWEEN $2 AND $3
                UNION SELECT primary_model FROM seats WHERE team_id=$1
                UNION SELECT fallback_model FROM seats WHERE team_id=$1
                UNION SELECT v.model_id FROM vision_specialists v JOIN seats s ON s.id=v.seat_id WHERE s.team_id=$1
             ) ORDER BY label,p.id")
            .bind(query.team).bind(from).bind(to).fetch_all(&mut *tx).await?;
        if query
            .profile
            .is_some_and(|id| !profiles.iter().any(|p| p.id == id))
        {
            return Err(Error::NotFound);
        }
        if query.statement || query.export {
            // Both views need a complete selection from one statement.
            // Exports keep the filters; a provider comparison cannot use them.
            let sql = if query.export {
                concat!(
                    include_str!("usage_scope.sql"),
                    include_str!("usage_export.sql")
                )
            } else if query.lines {
                concat!(include_str!("usage_scope.sql"), "
                    SELECT jsonb_build_object('usage_id',id,'day',day,'status',status,
                        'cost_nanos',cost_nanos::text,'cost_source',cost_source,
                        'input_tokens',input_tokens::text,'cached_tokens',cached_tokens::text,
                        'output_tokens',output_tokens::text,'reasoning_tokens',reasoning_tokens::text)
                    FROM calls ORDER BY day,id LIMIT 5001")
            } else {
                concat!(
                    include_str!("usage_scope.sql"),
                    include_str!("usage_statement.sql")
                )
            };
            let read = sqlx::query_scalar::<_, Value>(sql)
                .bind(from)
                .bind(to)
                .bind(query.team)
                .bind(query.seat)
                .bind(query.profile)
                .bind(&query.purpose)
                .bind(&query.cost)
                .bind(query.over)
                .bind(query.failed)
                .bind(&query.missing)
                .bind(&query.attribution);
            let result = if query.export {
                let mut snapshot = read
                    .fetch_optional(&mut *tx)
                    .await?
                    .ok_or(Error::Invalid("select at most 5000 usage requests"))?;
                snapshot["selection"] = json!({
                    "from":from,"to":to,"team":query.team,"seat":query.seat,"profile":query.profile,
                    "attribution":query.attribution,"purpose":query.purpose,"cost":query.cost,
                    "missing":query.missing,"over":query.over,"failed":query.failed,
                });
                log(
                    &mut tx,
                    human.id(),
                    None,
                    "usage.export_prepared",
                    json!({}),
                )
                .await?;
                snapshot
            } else {
                let rows = read.fetch_all(&mut *tx).await?;
                if query.lines && rows.len() > 5000 {
                    return Err(Error::Invalid("select at most 5000 usage requests"));
                }
                if admin {
                    let mut detail = json!({"team":query.team,"profile":query.profile,"from":from,"to":to,"statement":true});
                    if query.lines {
                        detail["lines"] = json!(true);
                    }
                    log(&mut tx, human.id(), None, "usage.inspected", detail).await?;
                }
                let mut statement =
                    json!({"from":from,"to":to,"team":query.team,"profile":query.profile});
                if query.lines {
                    statement["count"] = json!(rows.len());
                    statement["lines"] = Value::Array(rows);
                } else {
                    statement["days"] = Value::Array(rows);
                }
                statement
            };
            // Check the reader after any journal wait. Team ownership is
            // locked above; a company-wide grant may expire during the read.
            if query.team.is_none() {
                crate::local_access::require(
                    &mut tx,
                    human,
                    crate::local_access::Permission::ViewUsage,
                )
                .await?;
            } else {
                current_human(&mut tx, human).await?;
            }
            tx.commit().await?;
            return Ok(result);
        }
        // A pending call can settle while a report is being read. One SQL
        // statement gives totals, page and cursor the same visibility snapshot
        // without freezing the final access check in an older transaction.
        let mut series: Vec<Bucket> = sqlx::query_as(concat!(
            include_str!("usage_scope.sql"),
            ", groups AS (",
            include_str!("usage.sql"),
            "), page AS (
                SELECT id,started_at,profile_id,status,purpose,latency_ms,
                    input_tokens,output_tokens,cached_tokens,reasoning_tokens,cost_nanos,cost_source,
                    reserved_micros,excess_nanos,seat AS seat_id,scoped_task AS task_id
                FROM calls
                WHERE $12::uuid IS NULL OR (started_at,id)<(
                    SELECT started_at,id FROM calls WHERE id=$12)
                ORDER BY started_at DESC,id DESC LIMIT 21
            )
            SELECT groups.*,CASE WHEN dimension='total' THEN
                (SELECT coalesce(jsonb_agg(page ORDER BY started_at DESC,id DESC),'[]'::jsonb) FROM page)
                END AS recent FROM groups ORDER BY dimension,key"
        ))
        .bind(from)
        .bind(to)
        .bind(query.team)
        .bind(query.seat)
        .bind(query.profile)
        .bind(&query.purpose)
        .bind(&query.cost)
        .bind(query.over)
        .bind(query.failed)
        .bind(&query.missing)
        .bind(&query.attribution)
        .bind(query.before)
        .fetch_all(&mut *tx)
        .await?;
        // One scoped aggregate covers every page. Keep existing series dimensions
        // intact and preserve exact amounts, including explicitly reported zeros.
        let failure_costs = series
            .iter()
            .position(|b| b.dimension == "failures")
            .map(|index| {
                let b = series.remove(index);
                json!({
                    "calls":b.calls, "reported_calls":b.reported_calls,
                    "estimated_calls":b.estimated_calls, "free_calls":b.free_calls,
                    "unpriced":b.unpriced,
                    "reported_nanos":(b.reported_calls > 0).then(|| b.reported_nanos.to_string()),
                    "estimated_nanos":(b.estimated_calls > 0).then(|| b.estimated_nanos.to_string())
                })
            });
        let Json(mut recent) = series
            .iter_mut()
            .find_map(|bucket| bucket.recent.take())
            .ok_or(Error::Conflict("usage page is missing"))?;
        let next = if recent.len() > 20 {
            recent.truncate(20);
            recent.last().map(|c| c.id)
        } else {
            None
        };
        let budget: Option<Value> = if query.team.is_none() {
            Some(sqlx::query_scalar(
                "SELECT jsonb_build_object('daily_ceiling',(SELECT daily_ceiling FROM company_spend WHERE singleton),
                'task_reservations',(SELECT COALESCE(sum(ceiling_micros),0) FROM model_reservations WHERE day=$1),
                'processing_reservations',(SELECT COALESCE(sum(ceiling_micros),0) FROM processing_reservations WHERE day=$1),
                'probe_reservations',(SELECT COALESCE(sum(ceiling_micros),0) FROM model_probes WHERE day=$1))"
            ).bind(day).fetch_one(&mut *tx).await?)
        } else {
            None
        };
        // A slow aggregate can outlive a time-limited reporting grant or
        // a sign-in. Team ownership is held FOR SHARE until this commit.
        if query.team.is_none() {
            crate::local_access::require(
                &mut tx,
                human,
                crate::local_access::Permission::ViewUsage,
            )
            .await?;
        } else {
            current_human(&mut tx, human).await?;
        }
        if admin {
            log(
                &mut tx,
                human.id(),
                None,
                "usage.inspected",
                json!({"team":query.team,"seat":query.seat,"from":from,"to":to}),
            )
            .await?;
        }
        tx.commit().await?;
        let coverage = series
            .iter()
            .find(|bucket| bucket.dimension == "total")
            .map(Bucket::coverage)
            .ok_or(Error::Conflict("usage total is missing"))?;
        Ok(
            json!({"today":day,"from":from,"to":to,"team":query.team,"workers":workers,
            "profiles":profiles,"series":series,"recent":recent,"next_before":next,"budget":budget,
            "failure_costs":failure_costs,"coverage":coverage}),
        )
    }
}
