ALTER TABLE slack_ingress ADD COLUMN deliver_results boolean NOT NULL DEFAULT false;

CREATE TABLE slack_deliveries (
    task_id uuid PRIMARY KEY REFERENCES tasks(id),
    revision bigint NOT NULL,
    state text NOT NULL CHECK (state IN ('queued','reserved','sending','verified','uncertain','blocked')),
    token uuid,
    ready_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    lease_until timestamptz,
    channel text,
    message_ts text
);
CREATE INDEX slack_delivery_queue ON slack_deliveries (state,ready_at,task_id);
