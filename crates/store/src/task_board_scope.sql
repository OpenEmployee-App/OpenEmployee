WITH visible AS MATERIALIZED (
    SELECT t.id, t.updated_at, t.state, t.seat_id, t.revision,
           t.state NOT IN ('canceled','closed','done') AS is_open,
           t.state IN ('waiting_approval','needs_reconciliation') AS for_review,
           t.state IN ('closed','done') AS is_done
    FROM tasks t JOIN seats s ON s.id=t.seat_id
    WHERE ($2='admin' OR t.requester_id=$1 OR EXISTS (
        SELECT 1 FROM memberships m WHERE m.principal_id=$1 AND m.team_id=s.team_id))
      AND ($3::uuid IS NULL OR t.seat_id=$3)
      AND ($4='' OR strpos(lower(t.title),lower($4))>0)
), counts AS (
    SELECT count(*) AS "all", count(*) FILTER (WHERE is_open) AS open,
           count(*) FILTER (WHERE state='waiting') AS waiting,
           count(*) FILTER (WHERE for_review) AS review, count(*) FILTER (WHERE is_done) AS done,
           count(*) FILTER (WHERE state='canceled') AS canceled
    FROM visible
), selected AS (
    SELECT id, updated_at, state, seat_id, revision FROM visible
    WHERE CASE $5::text WHEN 'all' THEN true WHEN 'open' THEN is_open
                        WHEN 'review' THEN for_review WHEN 'done' THEN is_done
                        ELSE state=$5 END
)
