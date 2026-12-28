-- Approval is for this finite calendar and pinned roster only. The seed
-- task is provenance, never a source of data or continuing authority.
CREATE TABLE team_round_schedules (
    id uuid PRIMARY KEY,
    task_id uuid NOT NULL REFERENCES tasks(id),
    team_id uuid NOT NULL REFERENCES teams(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    owner_id uuid NOT NULL REFERENCES principals(id),
    owner_admin boolean NOT NULL,
    request_key text NOT NULL,
    digest text NOT NULL,
    definition jsonb NOT NULL,
    state text NOT NULL DEFAULT 'active'
        CHECK (state IN ('active','paused','held','revoked','completed')),
    reason text,
    revision bigint NOT NULL DEFAULT 1 CHECK (revision>0),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(owner_id,request_key)
);
CREATE INDEX team_round_schedules_by_team ON team_round_schedules(team_id,created_at DESC,id DESC);

CREATE TABLE team_round_schedule_seats (
    schedule_id uuid NOT NULL REFERENCES team_round_schedules(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    principal_id uuid NOT NULL REFERENCES principals(id),
    name text NOT NULL,
    mode text NOT NULL,
    role_digest text NOT NULL,
    PRIMARY KEY(schedule_id,seat_id)
);
CREATE INDEX scheduled_seat ON team_round_schedule_seats(seat_id,schedule_id);
CREATE INDEX scheduled_principal ON team_round_schedule_seats(principal_id,schedule_id);

CREATE TABLE team_round_occurrences (
    schedule_id uuid NOT NULL REFERENCES team_round_schedules(id),
    team_id uuid NOT NULL REFERENCES teams(id),
    project text NOT NULL,
    duty text NOT NULL,
    period text NOT NULL,
    work_item text NOT NULL,
    start_at timestamptz NOT NULL,
    check_at timestamptz NOT NULL,
    due_at timestamptz NOT NULL,
    state text NOT NULL DEFAULT 'planned' CHECK (state IN ('planned','missed','issued','canceled')),
    round_id uuid UNIQUE REFERENCES team_rounds(id),
    task_id uuid UNIQUE REFERENCES tasks(id),
    PRIMARY KEY(schedule_id,period),
    CHECK (start_at<check_at AND check_at<due_at),
    CHECK ((state='issued')=(round_id IS NOT NULL) AND (state='issued')=(task_id IS NOT NULL))
);
CREATE UNIQUE INDEX reserved_team_round ON team_round_occurrences(team_id,project,duty,period,work_item)
    WHERE state<>'canceled';
CREATE INDEX due_team_round ON team_round_occurrences(start_at,schedule_id) WHERE state='planned';

-- Do not silently revive a former employee's standing instruction when
-- their identity is enabled again or a reviewer is added back to the team.
CREATE FUNCTION hold_departed_round_schedules() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE team_round_schedules s SET state='held',revision=revision+1,
        reason=CASE WHEN s.owner_id=NEW.id THEN 'owner_unavailable' ELSE 'seat_unavailable' END
    WHERE s.state='active' AND (s.owner_id=NEW.id OR EXISTS (
        SELECT 1 FROM team_round_schedule_seats r WHERE r.schedule_id=s.id AND r.principal_id=NEW.id));
    RETURN NEW;
END
$$;
CREATE TRIGGER hold_departed_schedules AFTER UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled) EXECUTE FUNCTION hold_departed_round_schedules();

CREATE FUNCTION hold_demoted_round_schedules() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.role IN ('owner','reviewer') AND (TG_OP='DELETE' OR NEW.role='member') THEN
        UPDATE team_round_schedules SET state='held',revision=revision+1,reason='owner_unavailable'
        WHERE state='active' AND NOT owner_admin AND owner_id=OLD.principal_id AND team_id=OLD.team_id;
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER hold_demoted_schedules AFTER UPDATE OF role OR DELETE ON memberships
    FOR EACH ROW EXECUTE FUNCTION hold_demoted_round_schedules();

CREATE FUNCTION hold_changed_round_schedules() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE team_round_schedules s SET state='held',revision=revision+1,
        reason=CASE WHEN NEW.paused THEN 'seat_paused' WHEN NEW.id=s.seat_id
                    THEN 'manager_changed' ELSE 'roster_changed' END
    FROM team_round_schedule_seats r
    WHERE r.schedule_id=s.id AND r.seat_id=NEW.id AND s.state='active';
    RETURN NEW;
END
$$;
CREATE TRIGGER hold_changed_schedules AFTER UPDATE ON seats FOR EACH ROW
    WHEN ((NEW.paused AND NOT OLD.paused) OR NEW.team_id<>OLD.team_id
        OR NEW.principal_id<>OLD.principal_id OR NEW.role_digest<>OLD.role_digest OR NEW.mode<>OLD.mode
        OR (NEW.release_pending AND NOT OLD.release_pending))
    EXECUTE FUNCTION hold_changed_round_schedules();

-- Local and managed group updates may replace several rows together.
-- Check the effective right at commit, not an intermediate empty group.
CREATE FUNCTION hold_missing_round_requests(employee uuid, target uuid)
RETURNS void LANGUAGE sql AS $$
    UPDATE team_round_schedules s SET state='held',reason='request_access_changed',revision=revision+1
    WHERE s.state='active' AND NOT s.owner_admin
        AND (employee IS NULL OR s.owner_id=employee)
        AND EXISTS (
            SELECT 1 FROM team_round_schedule_seats r JOIN seats w ON w.id=r.seat_id
            WHERE r.schedule_id=s.id AND (target IS NULL OR r.seat_id=target)
              AND NOT w.company_requests AND NOT seat_request_granted(w.id,s.owner_id)
        )
$$;
CREATE FUNCTION hold_withdrawn_round_requests() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME IN ('local_group_members','managed_request_members') THEN
        PERFORM hold_missing_round_requests(OLD.principal_id,NULL);
    ELSIF TG_TABLE_NAME='request_allowlist' THEN
        PERFORM hold_missing_round_requests(OLD.principal_id,OLD.seat_id);
    ELSIF TG_TABLE_NAME='seats' THEN
        PERFORM hold_missing_round_requests(NULL,OLD.id);
    ELSIF TG_TABLE_NAME='managed_request_authorities' THEN
        PERFORM hold_missing_round_requests(NULL,r.seat_id)
        FROM managed_request_seats r WHERE r.authority_id=OLD.id;
    ELSE
        PERFORM hold_missing_round_requests(NULL,OLD.seat_id);
    END IF;
    RETURN NULL;
END
$$;
CREATE CONSTRAINT TRIGGER round_direct_withdrawal AFTER DELETE ON request_allowlist
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION hold_withdrawn_round_requests();
CREATE CONSTRAINT TRIGGER round_local_departure AFTER DELETE ON local_group_members
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION hold_withdrawn_round_requests();
CREATE CONSTRAINT TRIGGER round_local_withdrawal AFTER DELETE ON local_group_requesters
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION hold_withdrawn_round_requests();
CREATE CONSTRAINT TRIGGER round_group_departure AFTER DELETE ON managed_request_members
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION hold_withdrawn_round_requests();
CREATE CONSTRAINT TRIGGER round_group_withdrawal AFTER DELETE ON managed_request_seats
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION hold_withdrawn_round_requests();
CREATE CONSTRAINT TRIGGER round_open_intake_withdrawal AFTER UPDATE ON seats
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (OLD.company_requests AND NOT NEW.company_requests)
    EXECUTE FUNCTION hold_withdrawn_round_requests();
CREATE CONSTRAINT TRIGGER round_group_expiry AFTER UPDATE ON managed_request_authorities
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (NEW.expires_at<=clock_timestamp())
    EXECUTE FUNCTION hold_withdrawn_round_requests();

-- PostgreSQL's AT TIME ZONE picks one side of a fold. Require a single
-- matching instant, checking both offsets around the supplied wall clock.
CREATE FUNCTION round_wall_time(zone_name text, wall timestamp) RETURNS timestamptz
LANGUAGE sql STABLE STRICT AS $$
    WITH offsets AS (
        SELECT DISTINCT (probe AT TIME ZONE zone_name)-(probe AT TIME ZONE 'UTC') AS delta
        FROM (SELECT (wall AT TIME ZONE 'UTC') + n * interval '36 hours' AS probe
              FROM generate_series(-1,1) n) around
    ), candidates AS (
        SELECT (wall-delta) AT TIME ZONE 'UTC' AS chosen FROM offsets
    )
    SELECT CASE WHEN count(*)=1 THEN min(chosen) END FROM candidates
    WHERE chosen AT TIME ZONE zone_name=wall
$$;
