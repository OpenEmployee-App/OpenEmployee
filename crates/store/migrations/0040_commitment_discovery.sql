CREATE TABLE seat_discovery (
    seat_id uuid PRIMARY KEY REFERENCES seats(id),
    role_digest text NOT NULL,
    enabled_by uuid NOT NULL REFERENCES principals(id),
    next_scan timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX seat_discovery_due ON seat_discovery(next_scan,seat_id);

CREATE TABLE discovered_work (
    task_id uuid PRIMARY KEY REFERENCES tasks(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    role_digest text NOT NULL,
    commitment_id uuid NOT NULL REFERENCES commitments(id),
    commitment_revision bigint NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(commitment_id,commitment_revision)
);
CREATE INDEX discovered_work_daily ON discovered_work(seat_id,created_at);
CREATE INDEX discovery_open_tasks ON tasks(seat_id)
    WHERE state NOT IN ('done','closed','canceled');
CREATE INDEX discovery_promises ON commitments(seat_id,due_at,id)
    WHERE state IN ('planned','communicated');
