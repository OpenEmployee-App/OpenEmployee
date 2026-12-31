-- Retention is a separate, one-use approval. A rolling transcript never
-- becomes durable simply because the attendee can read it.
CREATE TABLE meeting_retention (
    visit_id uuid PRIMARY KEY REFERENCES meeting_visits(id),
    approved_by uuid NOT NULL REFERENCES principals(id),
    identity_revision uuid NOT NULL,
    assignment_id uuid,
    approved_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    allow_frames boolean NOT NULL,
    withdrawn_at timestamptz,
    CHECK (expires_at>approved_at AND expires_at<=approved_at+interval '30 days')
);
CREATE INDEX meeting_retention_due ON meeting_retention(expires_at)
    WHERE withdrawn_at IS NULL;

CREATE TABLE meeting_moments (
    id uuid PRIMARY KEY,
    visit_id uuid NOT NULL REFERENCES meeting_retention(visit_id),
    captured_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    ciphertext bytea NOT NULL CHECK(octet_length(ciphertext) BETWEEN 1 AND 16500),
    UNIQUE(visit_id,id)
);
CREATE INDEX meeting_moments_by_visit ON meeting_moments(visit_id,captured_at,id);

-- The assignment stands on its own if the source disappears. It never
-- contains a transcript, slide, quotation or a participant identity.
CREATE TABLE meeting_followups (
    task_id uuid PRIMARY KEY REFERENCES tasks(id),
    commitment_id uuid NOT NULL UNIQUE REFERENCES commitments(id),
    follow_up uuid NOT NULL UNIQUE REFERENCES tasks(id),
    CHECK(task_id<>follow_up)
);
CREATE TABLE meeting_decisions (
    visit_id uuid PRIMARY KEY,
    moment_id uuid NOT NULL,
    task_id uuid NOT NULL UNIQUE REFERENCES meeting_followups(task_id),
    accepted_by uuid NOT NULL REFERENCES principals(id),
    accepted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    FOREIGN KEY(visit_id,moment_id) REFERENCES meeting_moments(visit_id,id) ON DELETE CASCADE
);

CREATE FUNCTION erase_meeting_evidence() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM meeting_moments WHERE visit_id=NEW.visit_id;
    RETURN NULL;
END;
$$;
CREATE TRIGGER erase_meeting_evidence_on_withdrawal AFTER UPDATE OF withdrawn_at ON meeting_retention
    FOR EACH ROW WHEN (NEW.withdrawn_at IS NOT NULL) EXECUTE FUNCTION erase_meeting_evidence();

CREATE FUNCTION retire_meeting_evidence() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME='meeting_visits' THEN
        UPDATE meeting_retention SET withdrawn_at=clock_timestamp()
        WHERE visit_id=NEW.id AND withdrawn_at IS NULL;
    ELSIF TG_TABLE_NAME='memberships' THEN
        IF TG_OP='UPDATE' AND OLD.assignment_id=NEW.assignment_id AND OLD.role=NEW.role THEN
            RETURN NULL;
        END IF;
        UPDATE meeting_retention SET withdrawn_at=clock_timestamp()
        WHERE approved_by=OLD.principal_id AND assignment_id=OLD.assignment_id AND withdrawn_at IS NULL;
    ELSIF TG_TABLE_NAME='principals' THEN
        UPDATE meeting_retention SET withdrawn_at=clock_timestamp()
        WHERE approved_by=OLD.id AND withdrawn_at IS NULL;
    ELSIF TG_TABLE_NAME='tasks' THEN
        UPDATE meeting_retention SET withdrawn_at=clock_timestamp()
        WHERE visit_id IN (SELECT id FROM meeting_visits WHERE task_id=OLD.id) AND withdrawn_at IS NULL;
    END IF;
    RETURN NULL;
END;
$$;
CREATE TRIGGER retire_visit_evidence AFTER UPDATE OF revoked_at ON meeting_visits
    FOR EACH ROW WHEN (NEW.revoked_at IS NOT NULL) EXECUTE FUNCTION retire_meeting_evidence();
CREATE TRIGGER retire_owner_evidence AFTER UPDATE OR DELETE ON memberships
    FOR EACH ROW EXECUTE FUNCTION retire_meeting_evidence();
CREATE TRIGGER retire_approver_evidence AFTER UPDATE OF enabled,identity_revision,kind ON principals
    FOR EACH ROW WHEN (NOT NEW.enabled OR OLD.identity_revision<>NEW.identity_revision OR OLD.kind<>NEW.kind)
    EXECUTE FUNCTION retire_meeting_evidence();
CREATE TRIGGER retire_assignment_evidence AFTER UPDATE OF state,seat_id ON tasks
    FOR EACH ROW WHEN (NEW.state IN ('canceled','closed') OR NEW.seat_id<>OLD.seat_id)
    EXECUTE FUNCTION retire_meeting_evidence();


-- A message receipt proves transport, not the promised outcome. Pin read
-- versus delivery at the original receipt, before operations can change.
CREATE TABLE meeting_observations (
    attempt_id uuid PRIMARY KEY REFERENCES receipts(attempt_id),
    follow_up uuid NOT NULL REFERENCES tasks(id)
);
CREATE FUNCTION record_meeting_observation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO meeting_observations(attempt_id,follow_up)
      SELECT a.id,p.task_id FROM attempts a JOIN proposals p ON p.id=a.proposal_id
       JOIN operations o ON o.connection_id=a.connection AND o.capability=p.effect->>'capability'
      WHERE a.id=NEW.attempt_id AND p.effect#>>'{target,connection}'=a.connection::text
        AND o.definition#>>'{verification,kind}' IN ('read','readback')
        AND (EXISTS(SELECT FROM meeting_followups f WHERE f.follow_up=p.task_id)
             OR EXISTS(SELECT FROM meeting_promises m WHERE m.follow_up=p.task_id));
    RETURN NULL;
END;
$$;
CREATE TRIGGER record_meeting_observation AFTER INSERT ON receipts
    FOR EACH ROW WHEN (NEW.verified) EXECUTE FUNCTION record_meeting_observation();

CREATE VIEW meeting_verified_followups AS
    SELECT f.follow_up,f.commitment_id FROM meeting_followups f
    JOIN commitments c ON c.id=f.commitment_id
    JOIN tasks t ON t.id=f.follow_up AND t.seat_id=c.seat_id AND t.parent_id=f.task_id
    JOIN task_outcomes o ON o.task_id=t.id
    WHERE t.state='done' AND o.reviewed_by IS NOT NULL AND o.reviewed_by<>o.proposed_by
      AND EXISTS(SELECT FROM meeting_observations m
        JOIN receipts r ON r.attempt_id=m.attempt_id AND r.verified
        JOIN attempts a ON a.id=r.attempt_id AND a.outcome='verified' AND a.seat_id=t.seat_id
        JOIN proposals p ON p.id=a.proposal_id AND p.state='verified' AND p.task_id=t.id
        WHERE m.follow_up=t.id AND m.attempt_id=ANY(o.evidence));
