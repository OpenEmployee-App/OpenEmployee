-- A fresh reviewed binding is mandatory for import. Existing unscoped
-- tracker links never acquire a new organization or team by migration.
CREATE TABLE linear_assignment_scopes (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    local_team uuid NOT NULL REFERENCES teams(id),
    workspace_id uuid NOT NULL,
    reader_id uuid NOT NULL,
    team_id uuid NOT NULL,
    team_key text NOT NULL CHECK (team_key ~ '^[A-Z][A-Z0-9]{1,9}$'),
    verified_by uuid NOT NULL REFERENCES principals(id),
    verified_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    retired_at timestamptz
);

-- Revoking credentials or moving a connection retires the binding. Keep
-- the tombstone so a later enable cannot silently fall back to a legacy read.
CREATE FUNCTION retire_linear_assignment_scope() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE linear_assignment_scopes SET retired_at=clock_timestamp()
        WHERE connection_id=OLD.id AND retired_at IS NULL;
    IF FOUND THEN
        UPDATE tracker_links SET synced_at=NULL,revision=revision+1,suspended=true,
            last_failure='unauthorized',last_failed_at=clock_timestamp(),failures=least(failures+1,1000)
            WHERE connection_id=OLD.id;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER retire_linear_assignment_scope AFTER UPDATE ON connections
    FOR EACH ROW WHEN (OLD.provider='linear' AND (NOT NEW.enabled OR
        OLD.provider IS DISTINCT FROM NEW.provider OR OLD.endpoint IS DISTINCT FROM NEW.endpoint OR
        OLD.team_id IS DISTINCT FROM NEW.team_id OR OLD.secret IS DISTINCT FROM NEW.secret))
    EXECUTE FUNCTION retire_linear_assignment_scope();
