-- Reserve tokens before provider I/O, under the same lock as plan-wide spend.
ALTER TABLE swarm_runs
    ADD COLUMN reserved_tokens bigint NOT NULL DEFAULT 0 CHECK (reserved_tokens>=0),
    ADD COLUMN workspace_seconds bigint NOT NULL DEFAULT 0 CHECK (workspace_seconds>=0);
ALTER TABLE model_calls ADD COLUMN swarm_token_ceiling bigint CHECK (swarm_token_ceiling>0);
ALTER TABLE model_reservations ADD COLUMN swarm_unused_released boolean NOT NULL DEFAULT false;

UPDATE swarm_runs r SET reserved_tokens=coalesce((
    SELECT sum((estimate->>'input_tokens')::bigint+(estimate->>'output_tokens')::bigint)
    FROM swarm_reservations WHERE run_id=r.id AND actual IS NULL),0);
-- An in-flight call from a previous binary has no reliable token allowance.
-- Keep all headroom held until a receipt supplies measured usage.
UPDATE model_calls c SET swarm_token_ceiling=1000000
FROM model_reservations m JOIN swarm_children s ON s.task_id=m.task_id
WHERE c.reservation_id=m.id AND c.status='pending';
UPDATE swarm_runs r SET reserved_tokens=reserved_tokens+coalesce((
    SELECT sum(mc.swarm_token_ceiling) FROM model_calls mc
    JOIN model_reservations m ON m.id=mc.reservation_id
    JOIN swarm_children s ON s.task_id=m.task_id WHERE s.run_id=r.id),0);

CREATE FUNCTION swarm_call_tokens() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE rid uuid;
BEGIN
    SELECT s.run_id INTO rid FROM model_reservations m JOIN swarm_children s ON s.task_id=m.task_id
      WHERE m.id=NEW.reservation_id;
    IF NOT FOUND THEN RETURN NEW; END IF;
    IF TG_OP='INSERT' THEN
        UPDATE swarm_runs r SET reserved_tokens=reserved_tokens+NEW.swarm_token_ceiling
        FROM swarm_plans p WHERE r.id=rid AND (p.id,p.revision)=(r.plan_id,r.plan_revision)
            AND r.status='running' AND r.deadline>clock_timestamp()
            AND NEW.swarm_token_ceiling IS NOT NULL
            AND r.input_tokens+r.output_tokens+r.reserved_tokens+NEW.swarm_token_ceiling
                <=coalesce((p.plan#>>'{budget,max_tokens}')::bigint,1000000);
        IF NOT FOUND THEN
            RAISE EXCEPTION 'insufficient swarm token allowance' USING CONSTRAINT='swarm_token_limit';
        END IF;
    ELSIF OLD.status='pending' AND NEW.status<>'pending' AND NEW.input_tokens IS NOT NULL THEN
        UPDATE swarm_runs SET reserved_tokens=reserved_tokens-OLD.swarm_token_ceiling WHERE id=rid;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER swarm_token_journal AFTER INSERT OR UPDATE OF status ON model_calls
FOR EACH ROW WHEN (NEW.reservation_id IS NOT NULL) EXECUTE FUNCTION swarm_call_tokens();

-- Cancellation can release only a reservation that never reached the call
-- journal. Cost-unknown and in-flight attempts must stay charged.
CREATE FUNCTION swarm_release_unused() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE rid uuid;
BEGIN
    SELECT run_id INTO rid FROM swarm_children WHERE task_id=OLD.task_id;
    IF NOT FOUND THEN RETURN OLD; END IF;
    WITH unused AS (
        UPDATE model_reservations m SET swarm_unused_released=true
        WHERE m.task_id=OLD.task_id AND m.seat_id=OLD.seat_id AND m.lease_generation=OLD.generation
          AND NOT m.swarm_unused_released AND NOT EXISTS(
              SELECT FROM model_calls c WHERE c.reservation_id=m.id)
        RETURNING ceiling_micros
    ) UPDATE swarm_runs SET model_held_micros=model_held_micros-(
        SELECT sum(ceiling_micros) FROM unused)
      WHERE id=rid AND EXISTS(SELECT FROM unused);
    RETURN OLD;
END
$$;
CREATE TRIGGER swarm_release_unused_on_fence AFTER DELETE ON leases
FOR EACH ROW EXECUTE FUNCTION swarm_release_unused();

-- Queued browser, desktop and code jobs normally outlive the worker lease.
-- Keep a separate association instead of extending the worker's authority.
CREATE TABLE swarm_workspaces (
    lease_id uuid PRIMARY KEY REFERENCES workspace_leases(id) ON DELETE CASCADE,
    run_id uuid NOT NULL REFERENCES swarm_runs(id),
    execution_id uuid NOT NULL REFERENCES swarm_children(execution_id),
    requested_seconds integer NOT NULL CHECK(requested_seconds BETWEEN 1 AND 3600)
);
CREATE INDEX swarm_workspace_run ON swarm_workspaces(run_id,execution_id);
ALTER TABLE swarm_messages ADD COLUMN execution_id uuid REFERENCES swarm_children(execution_id);
UPDATE swarm_messages m SET execution_id=c.execution_id FROM swarm_children c
WHERE (c.run_id,c.node_id)=(m.run_id,m.source_node) AND c.attempt=1
    AND NOT EXISTS(SELECT FROM swarm_children n
        WHERE (n.run_id,n.node_id)=(c.run_id,c.node_id) AND n.attempt>1);
