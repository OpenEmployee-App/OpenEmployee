-- A reservation describes prepared context. Only a corresponding model_calls
-- row proves an attempt, and only a linked brief identifies the accepted call.
-- Keep opaque passage metadata independent of the cumulative authorization set.
CREATE TABLE research_call_evidence (
    reservation_id uuid PRIMARY KEY REFERENCES model_reservations(id),
    task_id uuid NOT NULL REFERENCES tasks(id),
    revision bigint NOT NULL,
    generation bigint NOT NULL,
    principal_id uuid NOT NULL REFERENCES principals(id),
    context_sha256 text NOT NULL CHECK (context_sha256 ~ '^[0-9a-f]{64}$'),
    passages jsonb NOT NULL CHECK (
        jsonb_typeof(passages) = 'array' AND jsonb_array_length(passages) <= 8
    ),
    UNIQUE (task_id, revision, generation, principal_id, reservation_id)
);

-- Historical drafts have no reconstructible call context. NULL is different
-- from a recorded call with an empty passage window.
ALTER TABLE research_briefs ADD COLUMN reservation_id uuid UNIQUE,
    ADD FOREIGN KEY (task_id, revision, generation, principal_id, reservation_id)
    REFERENCES research_call_evidence (task_id, revision, generation, principal_id, reservation_id);
