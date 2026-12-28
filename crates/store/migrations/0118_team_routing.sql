-- One opt-in queue per team, exact job version and execution mode.
CREATE TABLE assignment_queues (
    id uuid PRIMARY KEY,
    team_id uuid NOT NULL REFERENCES teams(id),
    role text NOT NULL,
    role_digest text NOT NULL,
    mode text NOT NULL CHECK (mode IN ('shadow','supervised','autonomous')),
    FOREIGN KEY (role,role_digest) REFERENCES role_versions(role,digest),
    UNIQUE (team_id,role,role_digest,mode)
);

CREATE TABLE queue_members (
    seat_id uuid PRIMARY KEY REFERENCES seats(id),
    queue_id uuid NOT NULL REFERENCES assignment_queues(id),
    enabled_by uuid NOT NULL REFERENCES principals(id),
    max_open integer NOT NULL CHECK (max_open BETWEEN 1 AND 100)
);
CREATE INDEX queue_members_by_queue ON queue_members(queue_id,seat_id);

CREATE VIEW current_queue_members AS
    SELECT q.id AS queue_id,q.team_id,m.seat_id,m.max_open
    FROM queue_members m JOIN assignment_queues q ON q.id=m.queue_id
    JOIN seats s ON s.id=m.seat_id AND s.team_id=q.team_id AND s.role=q.role
        AND s.role_digest=q.role_digest AND s.mode=q.mode
    JOIN principals p ON p.id=s.principal_id AND p.enabled
    JOIN principals h ON h.id=m.enabled_by AND h.enabled
    WHERE h.kind='admin' OR (h.kind='employee' AND EXISTS (
        SELECT 1 FROM memberships o WHERE o.team_id=q.team_id
            AND o.principal_id=h.id AND o.role='owner'));

-- A transfer or rollback of a seat is not an opt-in to its old queue.
CREATE FUNCTION clear_seat_routing() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM queue_members WHERE seat_id=OLD.id;
    RETURN NEW;
END;
$$;
CREATE TRIGGER reset_seat_routing AFTER UPDATE OF team_id,role,role_digest,mode,principal_id
    ON seats FOR EACH ROW WHEN ((OLD.team_id,OLD.role,OLD.role_digest,OLD.mode,OLD.principal_id)
        IS DISTINCT FROM (NEW.team_id,NEW.role,NEW.role_digest,NEW.mode,NEW.principal_id))
    EXECUTE FUNCTION clear_seat_routing();

-- Reinstating an account or a team owner must not re-enable old enrollments.
CREATE FUNCTION withdraw_queue_authority() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME='principals' THEN
        DELETE FROM queue_members WHERE enabled_by=OLD.id
            OR seat_id IN (SELECT id FROM seats WHERE principal_id=OLD.id);
    ELSIF OLD.role='owner' THEN
        DELETE FROM queue_members m USING assignment_queues q
          WHERE m.queue_id=q.id AND q.team_id=OLD.team_id AND m.enabled_by=OLD.principal_id;
    END IF;
    RETURN NULL;
END;
$$;
CREATE TRIGGER withdraw_disabled_queue_authority AFTER UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled) EXECUTE FUNCTION withdraw_queue_authority();
CREATE TRIGGER withdraw_old_queue_owner AFTER DELETE ON memberships
    FOR EACH ROW EXECUTE FUNCTION withdraw_queue_authority();
CREATE TRIGGER change_queue_owner AFTER UPDATE ON memberships
    FOR EACH ROW WHEN (OLD IS DISTINCT FROM NEW) EXECUTE FUNCTION withdraw_queue_authority();

-- Only a scoped digest is needed for continuity. Do not forward the routing
-- reference, old task, or previous requester's grants as task input.
CREATE TABLE queue_relationships (
    queue_id uuid NOT NULL REFERENCES assignment_queues(id),
    reference_digest text NOT NULL,
    seat_id uuid NOT NULL REFERENCES seats(id),
    PRIMARY KEY (queue_id,reference_digest)
);
CREATE TABLE routed_tasks (
    task_id uuid PRIMARY KEY REFERENCES tasks(id),
    queue_id uuid NOT NULL REFERENCES assignment_queues(id),
    assigned_to uuid NOT NULL REFERENCES seats(id)
);
