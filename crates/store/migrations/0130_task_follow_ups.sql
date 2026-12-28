-- A correction is an independent assignment, never delegated work. In
-- particular it must not participate in parent_id takeover or proof checks.
CREATE TABLE task_follow_ups (
    task_id uuid PRIMARY KEY REFERENCES tasks(id),
    original_id uuid NOT NULL REFERENCES tasks(id),
    original_revision bigint NOT NULL CHECK (original_revision > 0),
    conflicting_evidence boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK (task_id <> original_id)
);
CREATE INDEX follow_ups_by_original ON task_follow_ups(original_id, created_at DESC, task_id DESC);
