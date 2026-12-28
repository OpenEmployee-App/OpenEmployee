-- Task detail checks the origin of one request, never an entire employee inbox.
CREATE INDEX direct_intake_task ON intake (task_id, connection) WHERE provider='direct';
