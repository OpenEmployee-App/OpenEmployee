//! A task has a bounded lifetime reservation ledger. Do not infer calls from
//! consecutive events, or attribute general processing activity to this task.
use super::*;
use crate::{
    TokenUsage,
    local_access::{self, Permission},
    spend::{MAX_DAY_MICROS, MAX_MODEL_CALLS},
};
use serde::Serializer;

const INCOMPLETE: Error = Error::Conflict("could not verify the complete task usage ledger");
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

#[derive(Debug, Serialize)]
pub struct TaskUsage {
    task_id: Uuid,
    revision: i64,
    seat_id: Uuid,
    totals: Totals,
    attempts: Vec<Attempt>,
}

#[derive(Debug, Default, Serialize)]
struct Totals {
    reservations: usize,
    unused: usize,
    reserved_micros: i64,
    calls: usize,
    pending: usize,
    failed: usize,
    reported: usize,
    estimated: usize,
    free: usize,
    unpriced: usize,
    reported_nanos: String,
    estimated_nanos: String,
    over_ceiling: usize,
    metered: usize,
    cached_metered: usize,
    reasoning_metered: usize,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    cached_tokens: Option<i64>,
    reasoning_tokens: Option<i64>,
    timed: usize,
    latency_ms: Option<i64>,
}

#[derive(Debug, FromRow, Serialize)]
struct Attempt {
    reserved_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    purpose: Option<String>,
    status: String,
    reserved_micros: i64,
    #[serde(serialize_with = "nanos")]
    cost_nanos: Option<i64>,
    cost_source: Option<String>,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    cached_tokens: Option<i64>,
    reasoning_tokens: Option<i64>,
    latency_ms: Option<i64>,
    #[serde(skip)]
    matches_reservation: bool,
}

pub(super) fn nanos<S: Serializer>(value: &Option<i64>, serializer: S) -> Result<S::Ok, S::Error> {
    value.map(|n| n.to_string()).serialize(serializer)
}

fn add(total: &mut Option<i64>, value: Option<i64>) -> Result<(), Error> {
    if let Some(n) = value {
        let sum = total.unwrap_or_default().checked_add(n).ok_or(INCOMPLETE)?;
        if n < 0 || sum > MAX_SAFE_INTEGER {
            return Err(INCOMPLETE);
        }
        *total = Some(sum);
    }
    Ok(())
}

fn summarize(rows: &[Attempt]) -> Result<Totals, Error> {
    if rows.len() > MAX_MODEL_CALLS as usize {
        return Err(INCOMPLETE);
    }
    let mut stats = Totals {
        reservations: rows.len(),
        ..Default::default()
    };
    let (mut reported, mut estimated) = (0i128, 0i128);
    for row in rows {
        if !row.matches_reservation || !(0..=MAX_DAY_MICROS).contains(&row.reserved_micros) {
            return Err(INCOMPLETE);
        }
        stats.reserved_micros += row.reserved_micros;
        match (row.status.as_str(), row.started_at, row.purpose.as_deref()) {
            ("reserved", None, None) => stats.unused += 1,
            (
                status,
                Some(_),
                Some("task" | "document" | "vision" | "worker_embedding" | "worker_rerank"),
            ) => {
                stats.calls += 1;
                match status {
                    "pending" => stats.pending += 1,
                    "success" => (),
                    "invalid" | "unavailable" | "rejected" => stats.failed += 1,
                    _ => return Err(INCOMPLETE),
                }
            }
            _ => return Err(INCOMPLETE),
        }
        if matches!(row.status.as_str(), "reserved" | "pending") {
            if row.cost_nanos.is_some()
                || row.cost_source.is_some()
                || row.input_tokens.is_some()
                || row.output_tokens.is_some()
                || row.cached_tokens.is_some()
                || row.reasoning_tokens.is_some()
                || row.latency_ms.is_some()
            {
                return Err(INCOMPLETE);
            }
            continue;
        }
        match (row.cost_source.as_deref(), row.cost_nanos) {
            (Some("reported"), Some(n)) if n >= 0 => {
                stats.reported += 1;
                reported += i128::from(n);
            }
            (Some("estimate"), Some(n)) if n >= 0 => {
                stats.estimated += 1;
                estimated += i128::from(n);
            }
            (Some("free"), Some(0)) => stats.free += 1,
            (None, None) => stats.unpriced += 1,
            _ => return Err(INCOMPLETE),
        }
        if row
            .cost_nanos
            .is_some_and(|n| n > row.reserved_micros * 1_000)
        {
            stats.over_ceiling += 1;
        }
        match (row.input_tokens, row.output_tokens) {
            (Some(input), Some(output))
                if (TokenUsage {
                    input,
                    output,
                    cached: row.cached_tokens,
                    reasoning: row.reasoning_tokens,
                })
                .valid() =>
            {
                stats.metered += 1;
                stats.cached_metered += usize::from(row.cached_tokens.is_some());
                stats.reasoning_metered += usize::from(row.reasoning_tokens.is_some());
                add(&mut stats.input_tokens, row.input_tokens)?;
                add(&mut stats.output_tokens, row.output_tokens)?;
                add(&mut stats.cached_tokens, row.cached_tokens)?;
                add(&mut stats.reasoning_tokens, row.reasoning_tokens)?;
            }
            (None, None) if row.cached_tokens.is_none() && row.reasoning_tokens.is_none() => (),
            _ => return Err(INCOMPLETE),
        }
        stats.timed += usize::from(row.latency_ms.is_some());
        add(&mut stats.latency_ms, row.latency_ms)?;
    }
    stats.reported_nanos = reported.to_string();
    stats.estimated_nanos = estimated.to_string();
    Ok(stats)
}

impl Store {
    pub async fn task_usage(&self, human: &Human, task_id: Uuid) -> Result<TaskUsage, Error> {
        // A pool default of repeatable-read must not pin old access while
        // this request waits for another operator's changes to commit.
        let mut tx = self
            .pool
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        let access = local_access::access(&mut tx, human).await?;
        let (seat_id, team, revision): (Uuid, Uuid, i64) = sqlx::query_as(
            "SELECT t.seat_id, s.team_id, t.revision FROM tasks t
             JOIN seats s ON s.id=t.seat_id WHERE t.id=$1 FOR SHARE OF t,s",
        )
        .bind(task_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        // A usage grant alone confers no right to inspect another team's
        // individual tasks. Keep the assignment and membership stable here.
        let manager = if access.admin {
            true
        } else {
            sqlx::query_scalar::<_, bool>(
                "SELECT role='owner' FROM memberships WHERE principal_id=$1 AND team_id=$2
                AND (role='owner' OR (role='reviewer' AND $3)) FOR SHARE",
            )
            .bind(human.id())
            .bind(team)
            .bind(access.permits(Permission::ViewUsage))
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?
        };
        if !crate::live::reply_access(&mut tx, task_id, seat_id, true).await? {
            return Err(Error::NotFound);
        }

        // The original reservation identifies the team charged at dispatch.
        // Include earlier seats on this team, never a linked task or a foreign
        // team's ledger. Compute totals from this same bounded snapshot.
        let attempts = sqlx::query_as::<_, Attempt>(
            "SELECT r.reserved_at, c.started_at, c.purpose, coalesce(c.status,'reserved') AS status,
                    r.ceiling_micros AS reserved_micros, c.cost_nanos, c.cost_source, c.input_tokens,
                    c.output_tokens, c.cached_tokens, c.reasoning_tokens, c.latency_ms,
                    (c.id IS NULL OR (c.profile_id=r.profile_id AND c.day=r.day)) AS matches_reservation
             FROM (SELECT r.* FROM model_reservations r JOIN seats billed ON billed.id=r.seat_id
                   WHERE r.task_id=$1 AND billed.team_id=$2 LIMIT $3) r
             LEFT JOIN model_calls c ON c.reservation_id=r.id
             ORDER BY r.reserved_at,r.id",
        ).bind(task_id).bind(team).bind(MAX_MODEL_CALLS+1).fetch_all(&mut *tx).await?;

        // Check both readers at delivery, including for administrators. An
        // obsolete worker binding must not expose the old task's usage.
        // A local role or sign-in can expire while a transfer holds the task lock.
        current_human(&mut tx, human).await?;
        let readable: bool = sqlx::query_scalar(
            "SELECT task_knowledge_readable($1,$2) AND task_knowledge_current($1)
                AND ($3 OR EXISTS (SELECT 1 FROM effective_local_permissions
                    WHERE principal_id=$2 AND permission='view_usage'))",
        )
        .bind(task_id)
        .bind(human.id())
        .bind(manager)
        .fetch_one(&mut *tx)
        .await?;
        if !readable {
            return Err(Error::NotFound);
        }
        let totals = summarize(&attempts)?;
        if access.admin {
            log(
                &mut tx,
                human.id(),
                Some(task_id),
                "admin.task_usage_inspected",
                json!({"seat_id":seat_id}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(TaskUsage {
            task_id,
            seat_id,
            revision,
            totals,
            attempts,
        })
    }
}
