CREATE TABLE tracker_notifications (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    revision uuid NOT NULL,
    source_id text NOT NULL,
    signing_secret bytea NOT NULL
);

CREATE TABLE tracker_deliveries (
    connection_id uuid NOT NULL REFERENCES connections(id),
    delivery_id text NOT NULL,
    body_digest text NOT NULL,
    received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (connection_id,delivery_id),
    UNIQUE (connection_id,body_digest)
);
