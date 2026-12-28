-- The proof drawer, review inbox and final disposition use the same stop
-- boundary. This view carries no reviewer permission or guest payload.
CREATE INDEX workspace_open_code_by_task ON workspace_code_jobs(task_id,seat_id,task_revision)
    WHERE state IN ('queued','running','uncertain');

CREATE VIEW stopped_computer_reviews AS
SELECT j.id AS job_id,j.task_id,j.seat_id,j.task_revision,w.generation AS computer_generation
FROM workspace_code_jobs j
JOIN workspace_leases l ON l.id=j.lease_id AND l.seat_id=j.seat_id
JOIN workspaces w ON w.seat_id=j.seat_id
WHERE j.state='uncertain' AND j.result IS NULL AND l.closed_at IS NOT NULL
  AND w.state='off' AND w.generation>j.generation AND w.retired_until IS NULL
  AND NOT EXISTS (SELECT FROM current_workspace_leases a WHERE a.seat_id=w.seat_id)
  AND NOT EXISTS (SELECT FROM proposals p WHERE p.task_id=j.task_id
                  AND p.state IN ('dispatching','uncertain'))
  AND NOT EXISTS (SELECT FROM workspace_code_jobs other WHERE other.task_id=j.task_id
                  AND other.id<>j.id AND other.state IN ('queued','running','uncertain'));
