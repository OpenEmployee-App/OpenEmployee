-- Retain the authenticated origin even if its reply thread is unavailable.
CREATE INDEX chat_intake_task ON intake (task_id, provider, connection)
    WHERE provider IN ('slack', 'teams');
