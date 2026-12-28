states AS (
    SELECT r.id,a.task_id,a.seat_id,s.name,a.question,a.evidence,t.state,a.claimed_at,
           p.verified_at,r.check_at,r.due_at,r.owner_active,
           CASE WHEN t.seat_id<>a.seat_id OR s.principal_id<>a.principal_id THEN 'reassigned'
                WHEN t.state='needs_reconciliation' THEN 'reconcile'
                WHEN t.state IN ('closed','canceled') THEN t.state
                WHEN p.verified_at IS NOT NULL THEN 'complete'
                WHEN NOT worker.enabled THEN 'disabled'
                WHEN s.paused THEN 'paused'
                WHEN t.state='waiting_approval' OR t.state='done'
                  OR EXISTS(SELECT 1 FROM task_outcomes o WHERE o.task_id=t.id
                    AND o.revision=t.revision AND o.reviewed_by IS NULL) THEN 'review'
                WHEN t.state='running' THEN 'claimed'
                ELSE t.state END execution,
           CASE coalesce(sl.state,tm.state)
                WHEN 'verified' THEN 'confirmed' WHEN 'uncertain' THEN 'uncertain'
                WHEN 'blocked' THEN 'withheld' WHEN 'sending' THEN 'pending'
                WHEN 'queued' THEN 'pending' WHEN 'reserved' THEN 'pending'
                ELSE 'not_required' END delivery
    FROM page r JOIN team_round_assignments a ON a.round_id=r.id
    JOIN tasks t ON t.id=a.task_id JOIN seats s ON s.id=a.seat_id
    JOIN principals worker ON worker.id=a.principal_id
    JOIN team_round_proof p ON p.task_id=a.task_id
    LEFT JOIN slack_deliveries sl ON sl.task_id=t.id AND sl.revision=t.revision
    LEFT JOIN teams_deliveries tm ON tm.task_id=t.id AND tm.revision=t.revision
), flags AS (
    SELECT *, verified_at IS NOT NULL verified,
           coalesce(verified_at,statement_timestamp()) > due_at missed,
           (verified_at IS NULL AND (NOT owner_active OR statement_timestamp()>=check_at
                  OR execution NOT IN ('queued','claimed')))
               OR delivery IN ('withheld','uncertain') attention
    FROM states
)
