ALTER TABLE model_profiles ADD COLUMN unavailable_until timestamptz;
CREATE TABLE task_outcomes (
    task_id uuid PRIMARY KEY REFERENCES tasks(id),
    revision bigint NOT NULL,
    report text NOT NULL,
    evidence uuid[] NOT NULL,
    proposed_by uuid NOT NULL REFERENCES principals(id),
    reviewed_by uuid REFERENCES principals(id),
    shared_result text
);
