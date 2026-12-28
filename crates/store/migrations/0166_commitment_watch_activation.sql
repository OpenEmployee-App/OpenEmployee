-- Existing commitment follow-ups predate the link to the exact approval.
-- Preserve their evidence and deduplication keys without granting them
-- whichever activation happens to be current at upgrade.
ALTER TABLE discovered_work DROP CONSTRAINT discovered_work_check;
ALTER TABLE seat_discovery ADD CONSTRAINT nonzero_discovery_activation
    CHECK (activation <> '00000000-0000-0000-0000-000000000000'::uuid);
UPDATE discovered_work SET activation='00000000-0000-0000-0000-000000000000'
    WHERE commitment_id IS NOT NULL;
ALTER TABLE discovered_work
    ALTER COLUMN activation SET NOT NULL,
    ADD CONSTRAINT discovered_work_source CHECK (
        (commitment_id IS NOT NULL AND commitment_revision IS NOT NULL
           AND procedure_id IS NULL AND procedure_revision IS NULL)
        OR (commitment_id IS NULL AND commitment_revision IS NULL
           AND procedure_id IS NOT NULL AND procedure_revision IS NOT NULL)
    );

-- An old commitment watch cannot regain authority on owner reappointment.
DELETE FROM seat_discovery d USING seats s
WHERE d.seat_id=s.id AND NOT EXISTS (
    SELECT 1 FROM principals h JOIN principals a ON a.id=s.principal_id AND a.enabled
    WHERE h.id=d.enabled_by AND h.enabled AND (h.kind='admin' OR EXISTS (
        SELECT 1 FROM memberships m WHERE m.principal_id=h.id
          AND m.team_id=s.team_id AND m.role='owner'
    ))
);

CREATE OR REPLACE FUNCTION withdraw_procedure_discovery() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM seat_discovery d USING seats s
    WHERE d.seat_id=s.id AND s.team_id=OLD.team_id AND d.enabled_by=OLD.principal_id;
    RETURN NULL;
END $$;

CREATE FUNCTION end_discovery_authority() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM seat_discovery d USING seats s
    WHERE d.seat_id=s.id AND (d.enabled_by=OLD.id OR s.principal_id=OLD.id);
    RETURN NULL;
END $$;
CREATE TRIGGER end_discovery_authority AFTER UPDATE OF enabled,kind ON principals
    FOR EACH ROW WHEN ((OLD.enabled AND NOT NEW.enabled) OR OLD.kind<>NEW.kind)
    EXECUTE FUNCTION end_discovery_authority();

CREATE FUNCTION reset_discovery_scope() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM seat_discovery WHERE seat_id=OLD.id;
    RETURN NULL;
END $$;
CREATE TRIGGER reset_discovery_scope AFTER UPDATE OF team_id,role,role_digest,mode,principal_id ON seats
    FOR EACH ROW WHEN ((OLD.team_id,OLD.role,OLD.role_digest,OLD.mode,OLD.principal_id)
        IS DISTINCT FROM (NEW.team_id,NEW.role,NEW.role_digest,NEW.mode,NEW.principal_id))
    EXECUTE FUNCTION reset_discovery_scope();
