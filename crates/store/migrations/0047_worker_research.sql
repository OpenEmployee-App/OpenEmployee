CREATE TABLE seat_research (
    seat_id uuid PRIMARY KEY REFERENCES seats(id),
    role_digest text NOT NULL,
    revision bigint NOT NULL,
    policy jsonb NOT NULL,
    owner_id uuid NOT NULL REFERENCES principals(id)
);

-- Store opaque inputs only. The executor hydrates passages with the current
-- principal and data rules again when it resumes a task.
CREATE TABLE task_research (
    task_id uuid REFERENCES tasks(id),
    seat_id uuid REFERENCES seats(id),
    task_revision bigint NOT NULL,
    policy_revision bigint NOT NULL,
    searches integer NOT NULL DEFAULT 0,
    opens integer NOT NULL DEFAULT 0,
    chosen uuid[] NOT NULL DEFAULT '{}',
    last_count integer,
    PRIMARY KEY (task_id,seat_id,task_revision,policy_revision)
);
CREATE INDEX task_research_by_seat ON task_research (seat_id, task_id);
