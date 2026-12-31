-- A run holds a pinned parent assignment. Old snapshots cannot supply
-- execution authority for grants that were never pinned.
ALTER TABLE swarm_runs
    ADD COLUMN parent_revision bigint,
    ADD COLUMN parent_policy bigint,
    ADD COLUMN deadline timestamptz,
    ADD COLUMN used_tool_calls bigint NOT NULL DEFAULT 0 CHECK (used_tool_calls >= 0),
    ADD COLUMN used_messages bigint NOT NULL DEFAULT 0 CHECK (used_messages >= 0),
    ADD COLUMN used_storage_bytes bigint NOT NULL DEFAULT 0 CHECK (used_storage_bytes >= 0);
ALTER TABLE swarm_children
    ADD COLUMN attempt integer NOT NULL DEFAULT 1 CHECK(attempt > 0),
    ADD COLUMN expires_at timestamptz,
    ADD COLUMN seat_policy bigint,
    ADD COLUMN task_revision bigint,
    ADD COLUMN dispatched_by uuid REFERENCES principals(id);
ALTER TABLE swarm_evaluations ADD COLUMN reviewer uuid REFERENCES principals(id);
ALTER TABLE swarm_evidence ADD COLUMN reviewer uuid REFERENCES principals(id);

UPDATE swarm_runs SET status='paused' WHERE status IN ('queued','running');
UPDATE swarm_children SET state='paused',lease_token=gen_random_uuid()
    WHERE state IN ('queued','running');

CREATE TABLE swarm_reservations (
    id uuid PRIMARY KEY,
    run_id uuid NOT NULL REFERENCES swarm_runs(id),
    estimate jsonb NOT NULL,
    actual jsonb,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    settled_at timestamptz,
    CHECK ((actual IS NULL) = (settled_at IS NULL))
);
CREATE INDEX swarm_reservations_run ON swarm_reservations(run_id);

CREATE TABLE swarm_dispatch (
    proposal_id uuid PRIMARY KEY REFERENCES proposals(id),
    run_id uuid NOT NULL REFERENCES swarm_runs(id),
    child_id uuid NOT NULL REFERENCES swarm_children(id),
    execution_id uuid NOT NULL,
    parent_task uuid REFERENCES tasks(id),
    parent_policy bigint NOT NULL,
    plan_digest text NOT NULL,
    grant_digest text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX swarm_dispatch_run ON swarm_dispatch(run_id);
CREATE FUNCTION swarm_task_ready(task uuid) RETURNS boolean LANGUAGE sql STABLE AS $$
    SELECT NOT EXISTS (
        SELECT FROM swarm_children c JOIN swarm_runs r ON r.id=c.run_id
        WHERE c.task_id=task AND (c.state<>'running' OR r.status<>'running'
          OR c.expires_at IS NULL OR c.expires_at<=statement_timestamp()
          OR r.deadline IS NULL OR r.deadline<=statement_timestamp())
    )
$$;

-- Uncertain writes belong to the original attempt even after cancellation.
-- A generic task retry must not revive a child on its own.
CREATE FUNCTION swarm_event_append(rid uuid, name text, node text, seat uuid, info jsonb)
RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    PERFORM id FROM swarm_runs WHERE id=rid FOR UPDATE;
    INSERT INTO swarm_events(id,run_id,sequence,kind,node_id,actor_seat,details)
      SELECT gen_random_uuid(),rid,coalesce(max(sequence),0)+1,name,node,seat,info
      FROM swarm_events WHERE run_id=rid;
END
$$;
CREATE FUNCTION swarm_attempt_transition() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    record_child swarm_children%ROWTYPE;
    entry text;
BEGIN
    SELECT c.* INTO record_child FROM swarm_children c JOIN proposals p ON p.task_id=c.task_id
        WHERE p.id=NEW.proposal_id;
    IF NOT FOUND THEN RETURN NEW; END IF;
    IF TG_OP='INSERT' THEN
        IF NOT EXISTS(SELECT FROM swarm_dispatch d WHERE d.proposal_id=NEW.proposal_id
            AND d.execution_id=record_child.execution_id AND d.child_id=record_child.id) THEN
            RAISE EXCEPTION 'missing swarm dispatch lineage';
        END IF;
        UPDATE swarm_runs r SET used_tool_calls=used_tool_calls+1
            FROM swarm_plans p WHERE r.id=record_child.run_id
            AND (p.id,p.revision)=(r.plan_id,r.plan_revision)
            AND r.status='running' AND r.deadline>clock_timestamp()
            AND r.used_tool_calls+r.reserved_tool_calls < (p.plan#>>'{budget,max_tool_calls}')::bigint;
        IF NOT FOUND THEN RAISE EXCEPTION 'swarm dispatch budget exhausted'; END IF;
        entry:='tool_requested';
    ELSIF NEW.outcome=OLD.outcome THEN RETURN NEW;
    ELSIF NEW.outcome='uncertain' THEN entry:='uncertain_effect';
    ELSIF NEW.outcome='verified' THEN entry:='reconciled';
    ELSE entry:='failed';
    END IF;
    PERFORM swarm_event_append(record_child.run_id,entry,record_child.node_id,NEW.seat_id,
        jsonb_build_object('attempt',NEW.id,'proposal',NEW.proposal_id,'outcome',NEW.outcome));
    RETURN NEW;
END
$$;
CREATE TRIGGER swarm_attempt_journal AFTER INSERT OR UPDATE OF outcome ON attempts
    FOR EACH ROW EXECUTE FUNCTION swarm_attempt_transition();

-- Model accounting follows the existing single-use call journal. Unpriced
-- calls retain their full reservation; they never make headroom for a retry.
ALTER TABLE swarm_runs ADD COLUMN model_held_micros bigint NOT NULL DEFAULT 0 CHECK(model_held_micros>=0);
CREATE FUNCTION swarm_model_settled() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    rid uuid;
    reserved bigint;
BEGIN
    SELECT c.run_id,m.ceiling_micros INTO rid,reserved
    FROM model_reservations m JOIN swarm_children c ON c.task_id=m.task_id
    WHERE m.id=NEW.reservation_id;
    IF NOT FOUND THEN RETURN NEW; END IF;
    UPDATE swarm_runs SET
        input_tokens=input_tokens+coalesce(NEW.input_tokens,0),
        output_tokens=output_tokens+coalesce(NEW.output_tokens,0),
        spent_micros=spent_micros+coalesce((NEW.cost_nanos+999)/1000,0),
        model_held_micros=model_held_micros-CASE WHEN NEW.cost_nanos IS NULL THEN 0 ELSE reserved END
    WHERE id=rid;
    RETURN NEW;
END
$$;
CREATE TRIGGER swarm_meter AFTER UPDATE OF status ON model_calls
FOR EACH ROW WHEN (OLD.status='pending' AND NEW.status<>'pending' AND NEW.reservation_id IS NOT NULL)
EXECUTE FUNCTION swarm_model_settled();
