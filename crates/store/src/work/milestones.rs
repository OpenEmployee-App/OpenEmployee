use super::{DateTime, Deserialize, Error, FromRow, Serialize, TaskView, Tx, Utc};

#[derive(Debug, Serialize, Deserialize, FromRow)]
pub struct TaskMilestone {
    pub event: String,
    pub at: DateTime<Utc>,
}

// New journal events are private until their meaning is reviewed. Even a
// reviewer gets no actor, argument, receipt, note or source from this query.
const STATUS: &[&str] = &[
    "task.assigned",
    "task.routed",
    "task.revised",
    "task.transferred",
    "task.waiting",
    "task.canceled",
    "task.manually_closed",
    "task.outcome_verified",
];
const REVIEW: &[&str] = &[
    "task.discovered",
    "task.claimed",
    "task.held",
    "task.yielded",
    "task.corrected",
    "task.retry_requested",
    "task.report_retry_requested",
    "task.help_requested",
    "task.human_review_requested",
    "task.outcome_proposed",
    "lease.expired",
    "effect.proposed",
    "effect.waiting_approval",
    "effect.approved",
    "effect.previewed",
    "effect.dispatch_journaled",
    "effect.rejected",
    "effect.uncertain",
    "effect.reconciliation_requested",
    "effect.reconciled",
    "effect.verified",
];

pub(super) async fn recent(
    tx: &mut Tx<'_>,
    task: &TaskView,
    review: bool,
) -> Result<Vec<TaskMilestone>, Error> {
    let review_events = if review { REVIEW } else { &[] };
    // stream_seq orders commits for one task even when clocks tie. Filter
    // before limiting so private activity never displaces a visible entry.
    Ok(sqlx::query_as(
        "SELECT CASE
              WHEN h.event='task.discovered' AND d.procedure_id IS NOT NULL THEN 'task.procedure_watch'
              WHEN h.event='task.discovered' AND d.commitment_id IS NOT NULL THEN 'task.commitment_watch'
              ELSE h.event END AS event,h.at
         FROM history h JOIN tasks t ON t.id=h.task_id
         LEFT JOIN discovered_work d ON d.task_id=h.task_id AND h.event='task.discovered'
         WHERE h.task_id=$1 AND t.seat_id=$2 AND t.revision=$3 AND t.updated_at=$4
           AND (h.event<>'task.discovered' OR d.task_id IS NOT NULL)
           AND t.state=$5 AND (h.event=ANY($6) OR h.event=ANY($7))
         ORDER BY h.stream_seq DESC LIMIT 12",
    )
    .bind(task.id)
    .bind(task.seat_id)
    .bind(task.revision)
    .bind(task.updated_at)
    .bind(&task.state)
    .bind(STATUS)
    .bind(review_events)
    .fetch_all(&mut **tx)
    .await?)
}
