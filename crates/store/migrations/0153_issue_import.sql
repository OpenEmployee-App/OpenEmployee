-- A preview is not a task. No pre-upgrade assignment is imported or reactivated.
-- Only the human's draft is staged; remote text never enters this table.
CREATE TABLE issue_import_reviews (
    id uuid PRIMARY KEY,
    reviewer_id uuid NOT NULL REFERENCES principals(id),
    digest text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
    expires_at timestamptz NOT NULL DEFAULT clock_timestamp() + interval '10 minutes',
    draft jsonb,
    task_id uuid UNIQUE REFERENCES tasks(id),
    CHECK ((draft IS NULL) = (task_id IS NOT NULL))
);
CREATE INDEX issue_import_pending ON issue_import_reviews(reviewer_id, expires_at)
    WHERE task_id IS NULL;
