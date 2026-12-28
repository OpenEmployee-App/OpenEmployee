CREATE TABLE mail_sources (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    id uuid NOT NULL UNIQUE,
    seat_id uuid NOT NULL REFERENCES seats(id),
    role_digest text NOT NULL,
    duty text NOT NULL,
    approved_by uuid NOT NULL REFERENCES principals(id),
    lookback_hours integer NOT NULL CHECK (lookback_hours BETWEEN 1 AND 168),
    lower_bound timestamptz NOT NULL,
    cursor_sealed bytea,
    page_count integer NOT NULL DEFAULT 0 CHECK (page_count BETWEEN 0 AND 20),
    lease uuid,
    lease_until timestamptz,
    next_poll timestamptz NOT NULL DEFAULT clock_timestamp(),
    last_success timestamptz,
    last_failure text,
    failures integer NOT NULL DEFAULT 0,
    resyncs integer NOT NULL DEFAULT 0,
    last_resync timestamptz,
    paused boolean NOT NULL DEFAULT false,
    CHECK ((lease IS NULL) = (lease_until IS NULL))
);
CREATE INDEX mail_sources_due ON mail_sources(next_poll,connection_id) WHERE NOT paused;

-- Keep evidence after the source is unbound. A new binding has a new ID and
-- cannot authorize pending proposals from a prior mailbox configuration.
CREATE TABLE mail_items (
    task_id uuid PRIMARY KEY REFERENCES tasks(id),
    source_id uuid NOT NULL,
    connection_id uuid NOT NULL REFERENCES connections(id),
    message_id text NOT NULL,
    received_at timestamptz NOT NULL,
    evidence jsonb NOT NULL,
    UNIQUE(connection_id,message_id)
);
