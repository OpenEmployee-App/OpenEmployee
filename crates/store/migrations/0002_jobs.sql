ALTER TABLE tasks ADD COLUMN wake_on timestamptz;
ALTER TABLE tasks ADD COLUMN parent_id uuid REFERENCES tasks(id);

CREATE TABLE commitments (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES seats(id),
    created_by uuid NOT NULL REFERENCES principals(id),
    outcome text NOT NULL,
    due_at timestamptz NOT NULL,
    state text NOT NULL DEFAULT 'planned' CHECK (state IN ('planned','communicated','fulfilled','withdrawn')),
    revision bigint NOT NULL DEFAULT 1,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE commitment_tasks (
    commitment_id uuid NOT NULL REFERENCES commitments(id),
    task_id uuid NOT NULL REFERENCES tasks(id),
    PRIMARY KEY (commitment_id,task_id)
);
CREATE INDEX commitment_tasks_task ON commitment_tasks(task_id);
CREATE INDEX commitments_due ON commitments(due_at,id)
    WHERE state IN ('planned','communicated');
CREATE INDEX tasks_seat_due ON tasks(seat_id,priority DESC,ready_at,id)
    WHERE state='queued';
CREATE INDEX history_task_events ON history(task_id,seq);
