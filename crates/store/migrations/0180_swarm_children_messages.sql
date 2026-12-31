CREATE TABLE swarm_children (
    id uuid PRIMARY KEY,
    run_id uuid NOT NULL REFERENCES swarm_runs(id),
    node_id text NOT NULL,
    execution_id uuid NOT NULL,
    lease_token uuid NOT NULL UNIQUE,
    state text NOT NULL CHECK (state IN ('queued','running','paused','finished','failed','canceled','fenced')),
    seat_id uuid REFERENCES seats(id),
    grant_digest text NOT NULL,
    started_at timestamptz,
    finished_at timestamptz,
    UNIQUE (run_id, node_id),
    UNIQUE (execution_id)
);
CREATE INDEX swarm_children_active ON swarm_children(run_id, state)
    WHERE state IN ('queued','running','paused');

CREATE TABLE swarm_messages (
    id uuid PRIMARY KEY,
    run_id uuid NOT NULL REFERENCES swarm_runs(id),
    source_node text NOT NULL,
    destination_node text,
    kind text NOT NULL CHECK (kind IN ('request','result','evidence','question','escalation','approval_request','failure','uncertainty')),
    audience text NOT NULL,
    payload jsonb NOT NULL,
    payload_digest text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX swarm_messages_run ON swarm_messages(run_id, created_at, id);

CREATE TABLE swarm_evidence (
    id uuid PRIMARY KEY,
    run_id uuid NOT NULL REFERENCES swarm_runs(id),
    node_id text NOT NULL,
    kind text NOT NULL,
    digest text NOT NULL,
    source_revision text,
    artifact_id uuid REFERENCES artifacts(id),
    verified boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX swarm_evidence_run ON swarm_evidence(run_id, node_id, created_at);
