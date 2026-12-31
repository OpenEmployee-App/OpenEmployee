-- Bounded, revisioned coordination plans remain separate from ordinary task
-- delegation so every child can be fenced and audited independently.
CREATE TABLE swarm_plans (
    id uuid PRIMARY KEY,
    parent_seat uuid NOT NULL REFERENCES seats(id),
    task_id uuid REFERENCES tasks(id),
    commitment_id uuid REFERENCES commitments(id),
    revision bigint NOT NULL CHECK (revision > 0),
    plan_digest text NOT NULL,
    plan jsonb NOT NULL,
    created_by uuid NOT NULL REFERENCES principals(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (id, revision),
    UNIQUE (id, plan_digest)
);

CREATE TABLE swarm_runs (
    id uuid PRIMARY KEY,
    plan_id uuid NOT NULL REFERENCES swarm_plans(id),
    plan_digest text NOT NULL,
    status text NOT NULL CHECK (status IN ('draft','queued','running','paused','canceling','completed','failed','canceled')),
    started_at timestamptz,
    finished_at timestamptz,
    spent_micros bigint NOT NULL DEFAULT 0 CHECK (spent_micros >= 0),
    input_tokens bigint NOT NULL DEFAULT 0 CHECK (input_tokens >= 0),
    output_tokens bigint NOT NULL DEFAULT 0 CHECK (output_tokens >= 0),
    active_children integer NOT NULL DEFAULT 0 CHECK (active_children >= 0),
    created_by uuid NOT NULL REFERENCES principals(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX swarm_runs_plan ON swarm_runs(plan_id, created_at DESC);

CREATE TABLE swarm_events (
    id uuid PRIMARY KEY,
    run_id uuid NOT NULL REFERENCES swarm_runs(id),
    sequence bigint NOT NULL CHECK (sequence > 0),
    kind text NOT NULL,
    node_id text,
    actor_seat uuid REFERENCES seats(id),
    details jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (run_id, sequence)
);
CREATE INDEX swarm_events_run ON swarm_events(run_id, sequence);
