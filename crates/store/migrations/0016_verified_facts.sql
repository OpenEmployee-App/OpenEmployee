CREATE TABLE seat_facts (
    seat_id uuid NOT NULL REFERENCES seats(id),
    name text NOT NULL,
    version bigint NOT NULL CHECK (version>0),
    source_attempt uuid NOT NULL REFERENCES receipts(attempt_id),
    pointer text NOT NULL,
    created_by uuid NOT NULL REFERENCES principals(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    PRIMARY KEY(seat_id,name,version)
);
CREATE INDEX seat_facts_versions ON seat_facts(seat_id,name,version DESC);
