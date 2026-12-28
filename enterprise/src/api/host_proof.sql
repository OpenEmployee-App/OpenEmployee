-- Bind each challenge to the connection owning the host's advisory lock. A name,
-- pid or an application session alone is never evidence of machine health.
CREATE TABLE IF NOT EXISTS oe_host_sessions (
    host text PRIMARY KEY REFERENCES workspace_hosts(name) ON DELETE CASCADE,
    controller_id uuid NOT NULL UNIQUE,
    backend_pid int NOT NULL,
    backend_since timestamptz NOT NULL,
    registered_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    revision bigint NOT NULL DEFAULT 1,
    policy_revision bigint,
    epoch uuid,
    observed_at timestamptz,
    valid_until timestamptz,
    verdict text CHECK(verdict IN ('compliant','unknown','noncompliant','quarantined')),
    held boolean NOT NULL DEFAULT false
);

CREATE TABLE IF NOT EXISTS oe_host_observations (
    host text NOT NULL,
    revision bigint NOT NULL,
    controller_id uuid NOT NULL,
    policy_revision bigint NOT NULL,
    observed_at timestamptz NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    valid_until timestamptz NOT NULL,
    verdict text NOT NULL,
    held boolean NOT NULL,
    PRIMARY KEY(host,controller_id,revision)
);

-- Older rows cannot establish whether the proof was still current at
-- the end of the transaction. Preserve them without guessing a result.
ALTER TABLE oe_host_observations ADD COLUMN IF NOT EXISTS disposition text
    CHECK (disposition IN ('accepted','containment_only'));

CREATE OR REPLACE FUNCTION oe_live_host(host_name text,backend int,since_at timestamptz)
RETURNS boolean LANGUAGE sql STABLE AS $$
    SELECT EXISTS(
        SELECT FROM pg_locks l JOIN pg_stat_activity a USING(pid)
        WHERE l.locktype='advisory' AND l.granted AND l.mode='ExclusiveLock'
          AND l.pid=backend AND a.backend_start=since_at AND a.datname=current_database()
          AND l.database=a.datid AND l.objsubid=1
          AND l.classid::bigint=((hashtextextended('workspace-host:'||host_name,0) >> 32) & 4294967295)
          AND l.objid::bigint=(hashtextextended('workspace-host:'||host_name,0) & 4294967295)
    )
$$;

-- Leave a possibly powered machine occupying its slot until the provider
-- acknowledges stop. A late start reply cannot restore the old generation.
CREATE OR REPLACE FUNCTION oe_fence_host(host_name text) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    PERFORM seat_id FROM workspaces WHERE host=host_name ORDER BY seat_id FOR UPDATE;
    UPDATE workspace_leases l SET closed_at=least(l.expires_at,clock_timestamp())
        FROM workspaces w WHERE w.host=host_name AND w.seat_id=l.seat_id AND l.closed_at IS NULL;
    UPDATE workspaces SET state='stopping',generation=generation+1,retry_after=NULL,
        last_error='host_check_required',idle_since=NULL
        WHERE host=host_name AND state IN ('starting','running');
END $$;

CREATE OR REPLACE FUNCTION oe_register_workspace_controller(host_name text)
RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    started timestamptz;
BEGIN
    SELECT backend_start INTO STRICT started FROM pg_stat_activity WHERE pid=pg_backend_pid();
    IF NOT oe_live_host(host_name,pg_backend_pid(),started) THEN
        RAISE EXCEPTION 'workspace controller is not current';
    END IF;
    PERFORM name FROM workspace_hosts WHERE name=host_name FOR NO KEY UPDATE;
    IF coalesce((SELECT jsonb_typeof(rules->'workspace_proof')='object'
                 FROM company_control_versions ORDER BY revision DESC LIMIT 1), false) THEN
        PERFORM oe_fence_host(host_name);
    END IF;
    INSERT INTO oe_host_sessions(host,controller_id,backend_pid,backend_since)
    VALUES(host_name,gen_random_uuid(),pg_backend_pid(),started)
    ON CONFLICT(host) DO UPDATE SET controller_id=excluded.controller_id,
        backend_pid=excluded.backend_pid,backend_since=excluded.backend_since,
        registered_at=clock_timestamp(),revision=oe_host_sessions.revision+1,
        policy_revision=NULL,epoch=NULL,observed_at=NULL,valid_until=NULL,verdict=NULL;
END $$;

CREATE OR REPLACE FUNCTION oe_workspace_evidence_until(host_name text)
RETURNS timestamptz LANGUAGE plpgsql AS $$
DECLARE
    cutoff timestamptz;
BEGIN
    SELECT s.valid_until INTO cutoff FROM oe_host_sessions s
    JOIN oe_audit_retention r ON r.singleton AND NOT r.review_required AND r.stream_epoch=s.epoch
    WHERE s.host=host_name AND NOT s.held AND s.verdict='compliant'
      AND s.policy_revision=(SELECT max(revision) FROM company_control_versions)
      AND oe_live_host(s.host,s.backend_pid,s.backend_since)
    FOR SHARE OF s;
    IF cutoff>clock_timestamp() THEN RETURN cutoff; END IF;
    RETURN NULL;
END $$;

CREATE OR REPLACE FUNCTION oe_invalidate_host_proofs() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    row_name text;
BEGIN
    IF NOT coalesce((SELECT jsonb_typeof(rules->'workspace_proof')='object'
        FROM company_control_versions ORDER BY revision DESC LIMIT 1),false)
        AND NOT EXISTS(SELECT FROM oe_host_sessions WHERE policy_revision IS NOT NULL)
    THEN RETURN NULL; END IF;
    FOR row_name IN SELECT name FROM workspace_hosts ORDER BY name FOR NO KEY UPDATE LOOP
        PERFORM oe_fence_host(row_name);
    END LOOP;
    -- A report may already be signed but still in transit. Require the
    -- reporter to observe the current connection again after this change.
    UPDATE oe_host_sessions SET controller_id=gen_random_uuid(),registered_at=clock_timestamp(),
        observed_at=NULL,valid_until=NULL,verdict=NULL,policy_revision=NULL,
        epoch=NULL,revision=revision+1;
    RETURN NULL;
END $$;

CREATE OR REPLACE TRIGGER oe_workspace_policy_changed AFTER INSERT ON company_control_versions
    FOR EACH ROW EXECUTE FUNCTION oe_invalidate_host_proofs();
CREATE OR REPLACE TRIGGER oe_workspace_term_changed AFTER INSERT OR UPDATE OR DELETE ON oe_entitlements
    FOR EACH ROW EXECUTE FUNCTION oe_invalidate_host_proofs();
CREATE OR REPLACE TRIGGER oe_workspace_restore_changed AFTER UPDATE OF stream_epoch,review_required ON oe_audit_retention
    FOR EACH ROW WHEN (NEW.stream_epoch<>OLD.stream_epoch OR NEW.review_required<>OLD.review_required)
    EXECUTE FUNCTION oe_invalidate_host_proofs();
