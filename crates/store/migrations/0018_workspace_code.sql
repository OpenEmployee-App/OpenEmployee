CREATE TABLE workspace_code_jobs (
    id uuid PRIMARY KEY,
    task_id uuid NOT NULL REFERENCES tasks(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    lease_id uuid NOT NULL REFERENCES workspace_leases(id),
    task_revision bigint NOT NULL,
    policy_revision bigint NOT NULL,
    script text NOT NULL,
    state text NOT NULL CHECK (state IN ('queued','running','done','failed','uncertain','fenced')),
    generation bigint,
    result jsonb,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX workspace_code_queue ON workspace_code_jobs(seat_id,created_at) WHERE state='queued';
