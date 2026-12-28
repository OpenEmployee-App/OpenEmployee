-- A handoff names a confirmed proof and its complete dependency set. It
-- never grants a reader membership or saves the source values on the task.
CREATE TABLE task_calculations (
    task_id uuid PRIMARY KEY REFERENCES tasks(id),
    requester_id uuid NOT NULL REFERENCES principals(id),
    reader_session uuid NOT NULL,
    seat_id uuid NOT NULL REFERENCES seats(id),
    calculation_id uuid NOT NULL REFERENCES knowledge_calculations(id),
    receipt_digest text NOT NULL,
    citations uuid[] NOT NULL CHECK (cardinality(citations) BETWEEN 1 AND 6)
);

-- Keep this fence even if the requester revises the proof out of the task.
-- An old reservation must not outlive the exact read-only assignment.
CREATE TABLE calculation_reservations (
    reservation_id uuid PRIMARY KEY REFERENCES model_reservations(id),
    task_revision bigint NOT NULL,
    lease_generation bigint NOT NULL,
    policy_revision bigint NOT NULL,
    rules_revision bigint NOT NULL,
    receipt_digest text NOT NULL
);
