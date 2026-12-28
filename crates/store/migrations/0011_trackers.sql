CREATE TABLE tracker_links (
    task_id uuid PRIMARY KEY REFERENCES tasks(id),
    connection_id uuid NOT NULL REFERENCES connections(id),
    external_item text NOT NULL,
    revision bigint NOT NULL DEFAULT 1,
    upstream_assignee text,
    suspended boolean NOT NULL DEFAULT false,
    synced_at timestamptz,
    next_sync_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (connection_id,external_item)
);
CREATE INDEX tracker_sync_due ON tracker_links(next_sync_at,task_id);
CREATE TABLE tracker_assignees (
    connection_id uuid NOT NULL REFERENCES connections(id),
    external_actor text NOT NULL,
    seat_id uuid NOT NULL REFERENCES seats(id),
    PRIMARY KEY (connection_id,external_actor)
);
