-- Keep the personal link on the owner's side. Forgetting a conversation
-- removes this link but cannot withdraw work already assigned to a team.
CREATE TABLE assistant_handoffs (
    thread_id uuid NOT NULL REFERENCES assistant_threads(id) ON DELETE CASCADE,
    request_id uuid NOT NULL,
    task_id uuid NOT NULL UNIQUE REFERENCES tasks(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(thread_id,request_id)
);
