-- Work Desk's proof and cutoff rules, narrowed to the caller's own
-- escalations. Never materialize a message, question or evidence body.
permitted AS MATERIALIZED (
    SELECT r.id,r.check_at,c.due_at
    FROM readable_rounds r JOIN commitments c ON c.id=r.commitment_id
    JOIN tasks parent ON parent.id=r.task_id AND parent.seat_id=c.seat_id
    LEFT JOIN team_round_occurrences occurrence ON occurrence.round_id=r.id
    LEFT JOIN team_round_schedules schedule ON schedule.id=occurrence.schedule_id
    WHERE c.created_by=$1 AND r.team_id=$2 AND c.seat_id=$3
      -- A scheduled manager task deliberately has no copied reply destination.
      -- Its original conversation still limits where private counts can appear.
      AND NOT EXISTS (
          SELECT 1 FROM task_reply_routes origin
          WHERE origin.task_id IN (parent.id,schedule.task_id)
            AND (origin.withdrawn_at IS NOT NULL OR origin.connection_id<>$4
                 OR origin.provider<>$5 OR origin.channel<>$6))
), checks AS (
    SELECT proof.verified_at,r.due_at,
           (proof.verified_at IS NULL AND
             (statement_timestamp()>=r.check_at OR t.state NOT IN ('queued','running')
              OR t.seat_id<>a.seat_id OR s.principal_id<>a.principal_id
              OR NOT worker.enabled OR s.paused
              OR EXISTS(SELECT 1 FROM task_outcomes o WHERE o.task_id=t.id
                  AND o.revision=t.revision AND o.reviewed_by IS NULL)))
           OR COALESCE(sl.state,tm.state,'') IN ('blocked','uncertain') AS attention
    FROM permitted r JOIN team_round_assignments a ON a.round_id=r.id
    JOIN team_round_proof proof ON proof.task_id=a.task_id
    JOIN tasks t ON t.id=a.task_id JOIN seats s ON s.id=a.seat_id
    JOIN principals worker ON worker.id=a.principal_id
    LEFT JOIN task_reply_routes route ON route.task_id=t.id
        AND route.connection_id=$4 AND route.provider=$5 AND route.channel=$6
    LEFT JOIN slack_deliveries sl ON sl.task_id=route.task_id
        AND sl.revision=t.revision AND route.provider='slack'
    LEFT JOIN teams_deliveries tm ON tm.task_id=route.task_id
        AND tm.revision=t.revision AND route.provider='teams'
)
SELECT count(*) FILTER (WHERE attention) AS attention,
       count(*) FILTER (WHERE verified_at IS NULL) AS open,
       count(*) FILTER (WHERE verified_at IS NULL AND statement_timestamp()>due_at) AS overdue,
       count(*) FILTER (WHERE verified_at IS NOT NULL) AS verified,
       count(*) FILTER (WHERE verified_at>due_at) AS late
FROM checks
