use super::*;

#[derive(FromRow, Serialize)]
struct Costs {
    #[serde(skip)]
    study: bool,
    reservations: i64,
    unused: i64,
    reserved_micros: i64,
    calls: i64,
    pending: i64,
    failed: i64,
    free: i64,
    unpriced: i64,
    reported: i64,
    estimated: i64,
    // Period totals in nanodollars can exceed JavaScript's exact integer range.
    reported_nanos: String,
    estimated_nanos: String,
    over_ceiling: i64,
    timed: i64,
    latency_ms: Option<i64>,
    metered: i64,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
}

#[derive(Serialize)]
pub(super) struct Observation {
    as_of: DateTime<Utc>,
    elapsed_seconds: i64,
    assigned: Costs,
    study: Costs,
    pub(super) assigned_cost_complete: bool,
    pub(super) corrections: i64,
    corrected_tasks: i64,
    manual_closures: i64,
}

impl Observation {
    pub(super) fn reserved(&self) -> i64 {
        self.assigned.reserved_micros
    }
}

pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    report: &Qualification,
    as_of: DateTime<Utc>,
) -> Result<Observation, Error> {
    let costs: Vec<Costs> = sqlx::query_as(include_str!("usage.sql"))
        .bind(report.seat_id)
        .bind(report.started_at)
        .bind(as_of)
        .fetch_all(&mut **tx)
        .await?;
    let [assigned, study]: [Costs; 2] = costs
        .try_into()
        .map_err(|_| Error::Conflict("missing usage evidence"))?;
    debug_assert!(!assigned.study && study.study);
    // Historical work is not undone by withdrawing guidance. Never include
    // the note, its author, or personal preferences in coverage metrics.
    let (corrections, corrected_tasks, manual_closures): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),count(DISTINCT f.task_id),
            (SELECT count(*) FROM tasks t JOIN history h ON h.task_id=t.id
             WHERE t.seat_id=$1 AND h.event='task.manually_closed' AND h.at >= $2 AND h.at < $3)
            FROM qualification_corrections f WHERE f.seat_id=$1
              AND f.created_at >= $2 AND f.created_at < $3",
    )
    .bind(report.seat_id)
    .bind(report.started_at)
    .bind(as_of)
    .fetch_one(&mut **tx)
    .await?;
    Ok(Observation {
        as_of,
        elapsed_seconds: (as_of - report.started_at).num_seconds(),
        assigned_cost_complete: assigned.pending == 0 && assigned.unpriced == 0,
        corrections,
        corrected_tasks,
        manual_closures,
        assigned,
        study,
    })
}

// A reviewer can assess the work but may not have the team's usage grant.
// Redact only the response; the immutable close-time record stays complete.
pub(super) fn restrict(observation: &mut Value) {
    if let Some(row) = observation.as_object_mut() {
        row.remove("assigned");
        row.remove("study");
    }
}

pub(super) fn restrict_report(report: &mut Qualification) {
    if let Some(row) = report.result.as_mut().and_then(Value::as_object_mut) {
        row.remove("reserved_model_micros");
        if let Some(observation) = row.get_mut("observation") {
            restrict(observation);
        }
    }
}
