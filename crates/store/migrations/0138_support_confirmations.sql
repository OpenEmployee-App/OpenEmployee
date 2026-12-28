-- A human judgment about one Inbox item and a precise ticket observation.
-- Keep the message and status in their original, independently gated stores.
CREATE TABLE support_confirmations (
    mail_task uuid PRIMARY KEY REFERENCES mail_items(task_id),
    case_task uuid NOT NULL REFERENCES tasks(id),
    status_attempt uuid NOT NULL UNIQUE REFERENCES receipts(attempt_id),
    checked_by uuid NOT NULL REFERENCES principals(id),
    checked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    digest text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
    CHECK (case_task <> mail_task)
);
CREATE INDEX support_confirmations_case ON support_confirmations(case_task);
CREATE INDEX mail_items_review_time ON mail_items(source_id, received_at DESC, task_id DESC);
