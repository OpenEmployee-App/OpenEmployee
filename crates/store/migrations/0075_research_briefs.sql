-- A research finding is a private draft, never a receipt or task closure.
CREATE TABLE research_briefs (
    task_id uuid NOT NULL REFERENCES tasks(id),
    revision bigint NOT NULL,
    generation bigint NOT NULL,
    principal_id uuid NOT NULL REFERENCES principals(id),
    profile_id uuid NOT NULL REFERENCES model_profiles(id),
    finding jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(task_id,revision,generation)
);
