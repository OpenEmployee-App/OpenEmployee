CREATE TABLE task_feedback (
    id uuid PRIMARY KEY,
    task_id uuid NOT NULL REFERENCES tasks(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    author_id uuid NOT NULL REFERENCES principals(id),
    scope text NOT NULL CHECK (scope IN ('task','personal')),
    note text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    revoked_at timestamptz
);
CREATE INDEX task_feedback_current ON task_feedback(task_id,created_at) WHERE revoked_at IS NULL;
CREATE INDEX task_feedback_personal ON task_feedback(seat_id,author_id,created_at)
    WHERE scope='personal' AND revoked_at IS NULL;
