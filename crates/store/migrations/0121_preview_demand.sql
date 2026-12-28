-- An entry awaiting activation and an activated preview both reserve a
-- computer. A viewer reservation is useful only while its route is allowed.
CREATE INDEX preview_outstanding_lease ON preview_sessions(lease_id) WHERE revoked_at IS NULL;
CREATE INDEX preview_outstanding_actor ON preview_sessions(actor_id,service_id) WHERE revoked_at IS NULL;

CREATE VIEW current_preview_sessions AS
SELECT p.id,p.lease_id,d.authority,d.endpoint,w.state AS workspace_state
FROM preview_sessions p
JOIN preview_services d ON d.id=p.service_id AND d.enabled
JOIN preview_viewers v ON v.service_id=p.service_id AND v.actor_id=p.actor_id
JOIN principals person ON person.id=p.actor_id AND person.enabled AND person.kind IN ('admin','employee')
JOIN seats s ON s.id=d.seat_id AND NOT s.paused AND NOT s.release_pending
JOIN principals worker ON worker.id=s.principal_id AND worker.enabled
JOIN workspaces w ON w.seat_id=s.id AND w.host=d.host AND w.retired_until IS NULL
JOIN workspace_leases l ON l.id=p.lease_id AND l.seat_id=s.id AND l.actor_id=p.actor_id
    AND l.purpose='viewer' AND l.closed_at IS NULL AND l.expires_at>statement_timestamp()
WHERE p.revoked_at IS NULL AND (p.entry_hash IS NOT NULL OR p.cookie_hash IS NOT NULL)
    AND NOT EXISTS (SELECT 1 FROM (
        SELECT rules FROM company_control_versions ORDER BY revision DESC LIMIT 1
    ) policy WHERE policy.rules->'deny_capabilities' ? 'workspace.preview');

-- Both owner snapshots and the controller use the same test for demand.
CREATE VIEW current_workspace_leases AS
SELECT l.id,l.seat_id,l.purpose FROM workspace_leases l
WHERE l.closed_at IS NULL AND l.expires_at>statement_timestamp()
  AND (l.task_id IS NULL OR EXISTS (
      SELECT 1 FROM leases t WHERE t.task_id=l.task_id
        AND t.generation=l.task_generation AND t.expires_at>statement_timestamp()))
  AND (l.purpose<>'viewer' OR EXISTS (
      SELECT 1 FROM current_preview_sessions p WHERE p.lease_id=l.id));

-- Fence old entries even when the controller is offline. Resuming a seat,
-- restoring a person or relaxing policy must not revive a previous visit.
CREATE FUNCTION withdraw_preview_demand() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    person uuid;
    computer uuid;
    service uuid;
BEGIN
    IF TG_TABLE_NAME='principals' THEN
        IF OLD.kind='agent' THEN
            SELECT id INTO computer FROM seats WHERE principal_id=OLD.id;
            IF NOT FOUND THEN RETURN NULL; END IF;
        ELSE
            person := OLD.id;
        END IF;
    ELSIF TG_TABLE_NAME='seats' THEN
        computer := OLD.id;
    ELSIF TG_TABLE_NAME='preview_viewers' THEN
        service := OLD.service_id;
        person := OLD.actor_id;
    ELSIF TG_TABLE_NAME='preview_services' THEN
        service := OLD.id;
    ELSIF TG_TABLE_NAME<>'company_control_versions' THEN
        RAISE EXCEPTION 'unexpected preview authority change';
    END IF;
    WITH ended AS (
        UPDATE preview_sessions p SET revoked_at=clock_timestamp(),entry_hash=NULL,cookie_hash=NULL
        FROM preview_services d WHERE d.id=p.service_id AND p.revoked_at IS NULL
          AND (person IS NULL OR p.actor_id=person)
          AND (computer IS NULL OR d.seat_id=computer)
          AND (service IS NULL OR p.service_id=service)
        RETURNING p.lease_id
    )
    UPDATE workspace_leases SET closed_at=least(expires_at,clock_timestamp())
    WHERE id IN (SELECT lease_id FROM ended) AND purpose='viewer' AND closed_at IS NULL;
    RETURN NULL;
END
$$;
CREATE TRIGGER end_disabled_previews AFTER UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled) EXECUTE FUNCTION withdraw_preview_demand();
CREATE TRIGGER end_paused_previews AFTER UPDATE OF paused,release_pending ON seats
    FOR EACH ROW WHEN (NEW.paused OR NEW.release_pending) EXECUTE FUNCTION withdraw_preview_demand();
CREATE TRIGGER end_removed_previews AFTER DELETE OR UPDATE ON preview_viewers
    FOR EACH ROW EXECUTE FUNCTION withdraw_preview_demand();
CREATE TRIGGER end_retired_previews AFTER UPDATE OF enabled ON preview_services
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled) EXECUTE FUNCTION withdraw_preview_demand();
CREATE TRIGGER end_denied_previews AFTER INSERT ON company_control_versions
    FOR EACH ROW WHEN (NEW.rules->'deny_capabilities' ? 'workspace.preview')
    EXECUTE FUNCTION withdraw_preview_demand();

-- Older installations can have outstanding leases for inactive people,
-- paused seats, expired visits or disabled routes. Keep usable visits.
UPDATE preview_sessions p SET revoked_at=clock_timestamp(),entry_hash=NULL,cookie_hash=NULL
WHERE p.revoked_at IS NULL AND NOT EXISTS (SELECT 1 FROM current_preview_sessions v WHERE v.id=p.id);
UPDATE workspace_leases l SET closed_at=least(expires_at,clock_timestamp())
WHERE l.purpose='viewer' AND l.closed_at IS NULL
    AND NOT EXISTS (SELECT 1 FROM current_preview_sessions v WHERE v.lease_id=l.id);
