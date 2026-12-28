CREATE TABLE teams_result_routes (
    connection_id uuid NOT NULL,
    object_id uuid NOT NULL,
    sender_id uuid NOT NULL,
    chat_id text NOT NULL,
    CHECK (object_id <> sender_id),
    PRIMARY KEY(connection_id,object_id),
    FOREIGN KEY (connection_id,object_id) REFERENCES teams_actor_links(connection_id,object_id)
);

CREATE TABLE teams_deliveries (
    task_id uuid PRIMARY KEY REFERENCES tasks(id),
    revision bigint NOT NULL,
    state text NOT NULL CHECK (state IN ('queued','reserved','sending','verified','uncertain','blocked')),
    token uuid,
    ready_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    lease_until timestamptz,
    message_id text
);
CREATE INDEX teams_delivery_queue ON teams_deliveries (state,ready_at,task_id);
