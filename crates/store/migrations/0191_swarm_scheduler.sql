-- Keep retired children attached to their original tasks and broker receipts.
-- A current node may have at most one execution, including during takeover.
ALTER TABLE swarm_children DROP CONSTRAINT swarm_children_run_id_node_id_key,
    ADD COLUMN retired_at timestamptz;
CREATE UNIQUE INDEX swarm_current_node ON swarm_children(run_id,node_id) WHERE retired_at IS NULL;
CREATE UNIQUE INDEX swarm_attempt_number ON swarm_children(run_id,node_id,attempt);
ALTER TABLE swarm_runs ADD COLUMN scheduled boolean NOT NULL DEFAULT false,
    ADD COLUMN next_poll timestamptz NOT NULL DEFAULT clock_timestamp(),
    ADD COLUMN scheduler_owner uuid REFERENCES principals(id);
CREATE INDEX swarm_next_poll ON swarm_runs(next_poll,id)
    WHERE status IN ('queued','running','paused','canceling');
ALTER TABLE swarm_evaluations ADD COLUMN execution_id uuid REFERENCES swarm_children(execution_id);
ALTER TABLE swarm_evidence ADD COLUMN execution_id uuid REFERENCES swarm_children(execution_id);
UPDATE swarm_evaluations e SET execution_id=c.execution_id FROM swarm_children c
    WHERE (c.run_id,c.node_id)=(e.run_id,e.node_id);
UPDATE swarm_evidence e SET execution_id=c.execution_id FROM swarm_children c
    WHERE (c.run_id,c.node_id)=(e.run_id,e.node_id);
