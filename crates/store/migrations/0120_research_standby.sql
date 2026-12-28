-- One named standby for one revision of a direct private research task.
-- Retain ended rows to fence late edits and explain automatic recovery.
CREATE TABLE research_standbys (
    seq bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    id uuid UNIQUE NOT NULL,
    task_id uuid NOT NULL REFERENCES tasks(id),
    revision bigint NOT NULL CHECK (revision > 0),
    owner_id uuid NOT NULL REFERENCES principals(id),
    source_seat uuid NOT NULL REFERENCES seats(id),
    destination uuid NOT NULL REFERENCES seats(id),
    source_control bigint NOT NULL,
    destination_control bigint NOT NULL,
    access_digest text NOT NULL CHECK (access_digest ~ '^[0-9a-f]{64}$'),
    created_at timestamptz NOT NULL DEFAULT transaction_timestamp(),
    expires_at timestamptz NOT NULL,
    ended_at timestamptz,
    result text CHECK (result IN ('withdrawn','elapsed','skipped','transferred','restored')),
    CHECK (source_seat <> destination),
    CHECK ((ended_at IS NULL) = (result IS NULL)),
    CHECK (expires_at > created_at AND expires_at <= created_at + interval '24 hours')
);
CREATE UNIQUE INDEX one_current_standby
    ON research_standbys(task_id,revision) WHERE ended_at IS NULL;
CREATE INDEX standby_history ON research_standbys(task_id,revision,seq DESC);
CREATE INDEX standby_owner ON research_standbys(owner_id) WHERE ended_at IS NULL;

-- A later appointment or re-enabled account must not renew old consent.
CREATE FUNCTION retire_research_standbys() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME='memberships' THEN
        IF TG_OP='UPDATE' AND NEW.role='owner' THEN RETURN NULL; END IF;
        UPDATE research_standbys SET ended_at=clock_timestamp(),result='withdrawn'
        WHERE ended_at IS NULL AND owner_id=OLD.principal_id AND source_seat IN
            (SELECT id FROM seats WHERE team_id=OLD.team_id);
    ELSE
        UPDATE research_standbys SET ended_at=clock_timestamp(),result='withdrawn'
        WHERE ended_at IS NULL AND (owner_id=OLD.id OR EXISTS(
            SELECT 1 FROM seats WHERE principal_id=OLD.id AND id IN (source_seat,destination)));
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER retire_standby_on_demotion AFTER DELETE OR UPDATE OF role ON memberships
    FOR EACH ROW WHEN (OLD.role='owner') EXECUTE FUNCTION retire_research_standbys();
CREATE TRIGGER retire_standby_on_departure AFTER UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled) EXECUTE FUNCTION retire_research_standbys();
