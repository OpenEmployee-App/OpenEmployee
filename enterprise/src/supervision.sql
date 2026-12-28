-- Aggregate work and promises separately so a task joined to several promises
-- never multiplies either count. Capture totals before filtering the page.
WITH work AS (
    SELECT seat_id, count(*) AS open_tasks,
           count(*) FILTER (WHERE state='running') AS running,
           count(*) FILTER (WHERE state='waiting_approval') AS approvals,
           count(*) FILTER (WHERE state='needs_reconciliation') AS uncertain,
           count(*) FILTER (WHERE state='waiting') AS waiting
      FROM tasks
     WHERE state NOT IN ('done','closed','canceled')
     GROUP BY seat_id
), promises AS (
    SELECT seat_id, count(*) AS commitments,
           count(*) FILTER (WHERE due_at < statement_timestamp()) AS overdue,
           min(due_at) AS next_due
      FROM commitments
     WHERE state IN ('planned','communicated')
     GROUP BY seat_id
), workforce AS (
    SELECT s.id, s.name, s.team_id, tm.label AS team, s.role, s.role_digest,
           s.mode, s.paused, s.release_pending, p.enabled,
           coalesce(w.open_tasks,0) AS open_tasks, coalesce(w.running,0) AS running,
           coalesce(w.approvals,0) AS approvals, coalesce(w.uncertain,0) AS uncertain,
           coalesce(w.waiting,0) AS waiting, coalesce(c.commitments,0) AS commitments,
           coalesce(c.overdue,0) AS overdue, c.next_due
      FROM seats s JOIN teams tm ON tm.id=s.team_id JOIN principals p ON p.id=s.principal_id
      LEFT JOIN work w ON w.seat_id=s.id LEFT JOIN promises c ON c.seat_id=s.id
     WHERE ($1::uuid IS NULL OR s.team_id=$1)
), candidates AS (
    SELECT * FROM workforce
     WHERE ($2::uuid IS NULL OR id<$2)
       AND (NOT $3::boolean OR approvals+uncertain+overdue>0 OR release_pending)
     ORDER BY id DESC LIMIT ($4::bigint + 1)
), page AS (
    SELECT * FROM candidates ORDER BY id DESC LIMIT $4
)
SELECT jsonb_build_object(
    'as_of', statement_timestamp(),
    'totals', (SELECT jsonb_build_object(
        'seats', count(*), 'active', count(*) FILTER (WHERE enabled AND NOT paused),
        'release_pending', count(*) FILTER (WHERE release_pending),
        'open_tasks', coalesce(sum(open_tasks),0), 'running', coalesce(sum(running),0),
        'approvals', coalesce(sum(approvals),0), 'uncertain', coalesce(sum(uncertain),0),
        'commitments', coalesce(sum(commitments),0), 'overdue', coalesce(sum(overdue),0)
    ) FROM workforce),
    'items', coalesce((SELECT jsonb_agg(to_jsonb(page) ORDER BY id DESC) FROM page),'[]'),
    'next_before', CASE WHEN (SELECT count(*) FROM candidates)>$4
        THEN (SELECT id FROM page ORDER BY id LIMIT 1) END
)
