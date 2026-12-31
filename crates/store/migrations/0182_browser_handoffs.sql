CREATE TABLE browser_handoffs (
    id uuid PRIMARY KEY,
    task_id uuid NOT NULL REFERENCES tasks(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    assigned_human uuid NOT NULL REFERENCES principals(id),
    task_revision bigint NOT NULL CHECK (task_revision > 0),
    origin text NOT NULL,
    grant_digest text NOT NULL,
    expires_at timestamptz NOT NULL,
    state text NOT NULL CHECK (state IN ('pending','human_active','returned','expired','revoked','reconciliation')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX browser_handoffs_task ON browser_handoffs(task_id, state);
