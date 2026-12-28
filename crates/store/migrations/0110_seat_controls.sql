-- A stale confirmation must not undo a newer pause, including pause/resume/pause.
-- Task leases advance independently and must not block a manager from pausing.
ALTER TABLE seats ADD COLUMN control_revision bigint NOT NULL DEFAULT 1;

CREATE FUNCTION revise_seat_controls() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.control_revision := OLD.control_revision + 1;
    RETURN NEW;
END;
$$;

CREATE TRIGGER seat_controls_changed BEFORE UPDATE OF
    paused,release_pending,name,role,role_digest,mode,team_id,principal_id,
    primary_model,fallback_model,policy_revision
    ON seats FOR EACH ROW EXECUTE FUNCTION revise_seat_controls();
