-- Existing disks have no controller-verifiable identity. Do not adopt them.
ALTER TABLE workspaces ADD COLUMN simulation_disk uuid,
    ADD COLUMN archive_id uuid CHECK (archive_id IS NULL OR retired_until IS NOT NULL);

-- Keep the retired workspace and its relationships, even after its simulated
-- disk has gone. A second retirement is a new archive, never a retry.
CREATE TABLE workspace_archive_disposals (
    archive_id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES workspaces(seat_id),
    principal_id uuid NOT NULL REFERENCES principals(id),
    host text NOT NULL REFERENCES workspace_hosts(name),
    generation bigint NOT NULL,
    disk_id uuid NOT NULL,
    retired_until timestamptz NOT NULL,
    attempt_id uuid NOT NULL,
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at timestamptz,
    state text NOT NULL CHECK (state IN ('pending','disposed','manual','restored')),
    CHECK ((state='pending')=(finished_at IS NULL))
);
CREATE INDEX expired_simulation_archives ON workspaces(host,retired_until,seat_id)
    WHERE archive_id IS NOT NULL AND simulation_disk IS NOT NULL AND state='off';

-- Both reservation and final dispatch use this same gate. A stopped guest
-- is not evidence that a deadline, promise, attempt or grant was resolved.
CREATE VIEW eligible_simulated_archives AS
SELECT w.seat_id,s.principal_id,w.host,w.generation,w.archive_id,
       w.simulation_disk AS disk_id,w.retired_until
FROM workspaces w JOIN workspace_hosts h ON h.name=w.host
JOIN seats s ON s.id=w.seat_id JOIN principals p ON p.id=s.principal_id
WHERE h.provider='simulated' AND w.state='off' AND w.last_error IS NULL
    AND w.archive_id IS NOT NULL AND w.simulation_disk IS NOT NULL
    AND w.retired_until<=statement_timestamp() AND s.unbound_archive_until IS NULL
    AND s.paused AND NOT s.release_pending AND NOT p.enabled AND p.kind='agent'
    AND NOT EXISTS (SELECT FROM windows_bindings WHERE seat_id=s.id)
    AND NOT EXISTS (SELECT FROM workspace_task_grants WHERE seat_id=s.id)
    AND NOT EXISTS (SELECT FROM development_projects WHERE seat_id=s.id AND revoked_at IS NULL)
    AND NOT EXISTS (SELECT FROM preview_services WHERE seat_id=s.id AND enabled)
    AND NOT EXISTS (SELECT FROM workspace_leases WHERE seat_id=s.id AND closed_at IS NULL)
    AND NOT EXISTS (SELECT FROM leases WHERE seat_id=s.id)
    AND NOT EXISTS (SELECT FROM tasks WHERE seat_id=s.id AND state NOT IN ('done','closed','canceled'))
    AND NOT EXISTS (SELECT FROM commitments WHERE seat_id=s.id AND state IN ('planned','communicated'))
    AND NOT EXISTS (SELECT FROM attempts WHERE seat_id=s.id AND outcome IN ('dispatching','uncertain'))
    AND NOT EXISTS (SELECT FROM proposals a JOIN tasks t ON t.id=a.task_id
        WHERE t.seat_id=s.id AND a.state IN ('proposed','dispatching','uncertain'))
    AND NOT EXISTS (SELECT FROM workspace_code_jobs WHERE seat_id=s.id AND state IN ('queued','running','uncertain'))
    AND NOT EXISTS (SELECT FROM workspace_browser_jobs WHERE seat_id=s.id AND state IN ('queued','matched'));
