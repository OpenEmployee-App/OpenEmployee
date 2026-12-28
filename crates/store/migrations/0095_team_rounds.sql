-- Each occurrence is a promise plus an immutable list of named recipients.
-- Keep the expected set independent of the currently active worker roster.
CREATE TABLE team_rounds (
    id uuid PRIMARY KEY,
    task_id uuid NOT NULL REFERENCES tasks(id),
    revision bigint NOT NULL CHECK (revision > 0),
    team_id uuid NOT NULL REFERENCES teams(id),
    commitment_id uuid UNIQUE NOT NULL REFERENCES commitments(id),
    project text NOT NULL,
    duty text NOT NULL,
    period text NOT NULL,
    work_item text NOT NULL,
    zone text NOT NULL,
    check_at timestamptz NOT NULL,
    digest text NOT NULL,
    role_digest text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(team_id,project,duty,period,work_item)
);
CREATE INDEX team_round_history ON team_rounds(team_id,created_at DESC,id DESC);
CREATE INDEX team_round_parent ON team_rounds(task_id);
CREATE TABLE team_round_assignments (
    round_id uuid NOT NULL REFERENCES team_rounds(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    principal_id uuid NOT NULL REFERENCES principals(id),
    task_id uuid UNIQUE NOT NULL REFERENCES tasks(id),
    question text NOT NULL,
    evidence text NOT NULL,
    claimed_at timestamptz,
    completed_at timestamptz,
    PRIMARY KEY(round_id,seat_id)
);

-- The scheduled check is already durable when the assignment is created.
-- Preserve event times even if no monitoring process runs through cutoff.
CREATE FUNCTION track_round_task() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.state = 'running' THEN
        UPDATE team_round_assignments SET claimed_at = clock_timestamp()
        WHERE task_id = NEW.id AND seat_id = NEW.seat_id AND claimed_at IS NULL;
    ELSIF NEW.state = 'done' THEN
        UPDATE team_round_assignments SET completed_at = clock_timestamp()
        WHERE task_id = NEW.id AND seat_id = NEW.seat_id AND completed_at IS NULL;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER round_task_progress AFTER UPDATE OF state ON tasks
FOR EACH ROW WHEN (NEW.parent_id IS NOT NULL AND OLD.state IS DISTINCT FROM NEW.state
                    AND NEW.state IN ('running','done'))
EXECUTE FUNCTION track_round_task();

-- A readback is sufficient only for deterministic replay. On a live seat
-- require the reviewed outcome, with evidence from the actual assignee.
CREATE VIEW team_round_proof AS
SELECT a.task_id, a.round_id,
    CASE WHEN t.state='done' AND t.seat_id=a.seat_id AND s.principal_id=a.principal_id
        AND task_knowledge_current(t.id)
        AND (CASE WHEN s.mode='replay' THEN EXISTS(
            SELECT 1 FROM proposals p JOIN attempts x ON x.proposal_id=p.id
            JOIN receipts r ON r.attempt_id=x.id
            WHERE p.task_id=t.id AND p.revision=t.revision AND p.state='verified'
              AND x.seat_id=a.seat_id AND x.outcome='verified' AND r.verified
        ) ELSE EXISTS(
            SELECT 1 FROM task_outcomes o WHERE o.task_id=t.id AND o.revision=t.revision
            AND o.reviewed_by IS NOT NULL AND o.proposed_by=a.principal_id
            AND cardinality(o.evidence)>0
        ) END)
    THEN a.completed_at END AS verified_at
FROM team_round_assignments a JOIN tasks t ON t.id=a.task_id JOIN seats s ON s.id=a.seat_id;
