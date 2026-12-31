CREATE TABLE swarm_evaluations (
    id uuid PRIMARY KEY,
    run_id uuid NOT NULL REFERENCES swarm_runs(id),
    node_id text,
    evaluator text NOT NULL,
    status text NOT NULL CHECK (status IN ('passed','failed','blocked','inconclusive')),
    independent boolean NOT NULL,
    details_digest text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX swarm_evaluations_run ON swarm_evaluations(run_id, created_at, id);
