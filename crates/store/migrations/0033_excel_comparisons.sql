CREATE TABLE excel_comparisons (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES windows_bindings(seat_id),
    workbook text NOT NULL,
    sha256 text NOT NULL,
    sheet text NOT NULL,
    left_cell text NOT NULL,
    right_cell text NOT NULL,
    enabled boolean NOT NULL DEFAULT true
);
CREATE UNIQUE INDEX excel_enabled ON excel_comparisons(seat_id) WHERE enabled;
CREATE TABLE excel_jobs (
    id uuid PRIMARY KEY,
    task_id uuid NOT NULL REFERENCES tasks(id),
    task_revision bigint NOT NULL,
    policy_revision bigint NOT NULL,
    comparison_id uuid NOT NULL REFERENCES excel_comparisons(id),
    lease_id uuid NOT NULL REFERENCES workspace_leases(id),
    generation bigint,
    state text NOT NULL CHECK(state IN ('queued','running','matched','different','unconfirmed','fenced')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(task_id,task_revision)
);
CREATE INDEX excel_pending ON excel_jobs (created_at) WHERE state IN ('queued','running');

CREATE VIEW current_excel_jobs AS
    SELECT j.id,j.task_id,j.lease_id,j.state,c.seat_id,c.workbook,c.sha256,c.sheet,c.left_cell,c.right_cell,
           w.host,b.target,w.generation,w.state AS workspace_state,l.expires_at
    FROM excel_jobs j JOIN excel_comparisons c ON c.id=j.comparison_id
    JOIN windows_bindings b ON b.seat_id=c.seat_id
    JOIN workspaces w ON w.seat_id=c.seat_id AND w.host=b.host
    JOIN workspace_leases l ON l.id=j.lease_id AND l.seat_id=c.seat_id AND l.purpose='desktop'
    JOIN workspace_task_grants g ON g.seat_id=c.seat_id AND g.host=b.host AND g.purpose='desktop'
    JOIN tasks t ON t.id=j.task_id AND t.seat_id=c.seat_id
    JOIN seats s ON s.id=c.seat_id JOIN principals p ON p.id=s.principal_id AND p.id=l.actor_id
    JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
    WHERE t.state='waiting' AND t.revision=j.task_revision AND s.policy_revision=j.policy_revision
        AND s.mode IN ('supervised','autonomous') AND NOT s.paused AND p.enabled AND c.enabled AND b.enabled
        AND w.retired_until IS NULL AND l.closed_at IS NULL AND l.expires_at>clock_timestamp()
        AND r.pack->'capabilities' ?& ARRAY['workspace.desktop','workspace.excel.compare'];
