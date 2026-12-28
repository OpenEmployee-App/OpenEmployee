-- A transfer or a role release cannot silently drop a delivery requirement.
-- A new owner must bind another verified connection and collect fresh evidence.
CREATE TABLE development_delivery (
    task_id uuid PRIMARY KEY REFERENCES tasks(id),
    binding_id uuid NOT NULL UNIQUE,
    seat_id uuid NOT NULL REFERENCES seats(id),
    role_digest text NOT NULL,
    configuration jsonb NOT NULL,
    approved_by uuid NOT NULL REFERENCES principals(id),
    approved_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
