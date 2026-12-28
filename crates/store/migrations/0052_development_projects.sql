-- Immutable per-task project identity also selects the private working directory
-- on a seat's disk. A replacement grant always receives a fresh identity.
CREATE TABLE development_projects (
    id uuid PRIMARY KEY,
    task_id uuid NOT NULL REFERENCES tasks(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    role_digest text NOT NULL,
    host text NOT NULL REFERENCES workspace_hosts(name),
    configuration jsonb NOT NULL,
    max_commands integer NOT NULL CHECK (max_commands BETWEEN 1 AND 128),
    approved_by uuid NOT NULL REFERENCES principals(id),
    approved_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    revoked_at timestamptz
);
CREATE UNIQUE INDEX development_active_task ON development_projects(task_id)
    WHERE revoked_at IS NULL;
ALTER TABLE workspace_code_jobs ADD COLUMN project_id uuid REFERENCES development_projects(id);
CREATE INDEX development_history ON workspace_code_jobs(project_id, created_at)
    WHERE project_id IS NOT NULL;

-- A task can move via the tracker or a local takeover. Neither route should
-- let the replacement (or a later transfer back) inherit a repository grant.
CREATE FUNCTION retire_task_project() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE development_projects SET revoked_at=clock_timestamp()
        WHERE task_id=OLD.id AND revoked_at IS NULL;
    RETURN NEW;
END
$$;
CREATE TRIGGER retire_project_after_move AFTER UPDATE OF seat_id ON tasks
    FOR EACH ROW WHEN (OLD.seat_id IS DISTINCT FROM NEW.seat_id)
    EXECUTE FUNCTION retire_task_project();
