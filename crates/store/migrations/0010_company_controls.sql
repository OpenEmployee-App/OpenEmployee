CREATE TABLE company_control_versions (
    revision bigint PRIMARY KEY CHECK (revision>0),
    rules jsonb NOT NULL,
    created_by uuid NOT NULL REFERENCES principals(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
