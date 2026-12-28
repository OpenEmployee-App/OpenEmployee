CREATE TABLE IF NOT EXISTS oe_supervision_schedules (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    team_id uuid REFERENCES teams(id),
    owner_id uuid NOT NULL REFERENCES principals(id),
    enabled boolean NOT NULL,
    revision bigint NOT NULL CHECK(revision>0),
    minute_utc int NOT NULL CHECK(minute_utc BETWEEN 0 AND 1439),
    weekday int CHECK(weekday BETWEEN 1 AND 7),
    overdue int CHECK(overdue BETWEEN 1 AND 1000000),
    approvals int CHECK(approvals BETWEEN 1 AND 1000000),
    uncertain int CHECK(uncertain BETWEEN 1 AND 1000000),
    destination uuid REFERENCES oe_audit_destinations(id),
    next_report timestamptz NOT NULL,
    next_check timestamptz NOT NULL DEFAULT clock_timestamp(),
    last_check timestamptz,
    active text[] NOT NULL DEFAULT '{}',
    UNIQUE NULLS NOT DISTINCT(team_id)
);
CREATE INDEX IF NOT EXISTS oe_supervision_due ON oe_supervision_schedules (next_check,id) WHERE enabled;
CREATE TABLE IF NOT EXISTS oe_supervision_reports (
    seq bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    id uuid UNIQUE NOT NULL DEFAULT gen_random_uuid(),
    schedule uuid NOT NULL REFERENCES oe_supervision_schedules(id),
    revision bigint NOT NULL,
    observed_at timestamptz NOT NULL,
    scheduled_for timestamptz,
    intervals bigint NOT NULL CHECK(intervals>=0),
    counts jsonb NOT NULL,
    raised text[] NOT NULL,
    cleared text[] NOT NULL,
    destination uuid REFERENCES oe_audit_destinations(id),
    state text NOT NULL CHECK(state IN('local','pending','accepted','withheld')),
    attempts integer NOT NULL DEFAULT 0,
    next_attempt timestamptz NOT NULL DEFAULT clock_timestamp(),
    lease uuid,
    last_result text,
    accepted_at timestamptz,
    UNIQUE(schedule,revision,scheduled_for)
);
CREATE INDEX IF NOT EXISTS oe_supervision_history ON oe_supervision_reports(schedule,seq DESC);
CREATE INDEX IF NOT EXISTS oe_supervision_pending ON oe_supervision_reports(next_attempt,seq) WHERE state='pending';

-- A change of audience must never retarget existing messages. A send
-- already in flight keeps its attempt but cannot mark a new revision sent.
CREATE OR REPLACE FUNCTION oe_supervision_withhold() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    WITH changed AS (
        UPDATE oe_supervision_reports
           SET state='withheld', lease=NULL,
               last_result=CASE WHEN lease IS NOT NULL THEN 'unconfirmed' ELSE last_result END
         WHERE schedule=NEW.id AND state='pending'
        RETURNING seq,id,revision,last_result
    )
    INSERT INTO history(actor_id,event,detail)
        SELECT NEW.owner_id,
               CASE WHEN last_result='unconfirmed' THEN 'supervision.report_withheld_unconfirmed'
                    ELSE 'supervision.report_withheld' END,
               jsonb_build_object('report',id,'schedule',NEW.id,'revision',revision)
        FROM changed
        WHERE current_setting('openemployee.supervision_editor',true)=NEW.owner_id::text
        ORDER BY seq;
    RETURN NEW;
END
$$;
CREATE OR REPLACE TRIGGER oe_supervision_revision AFTER UPDATE OF revision,enabled ON oe_supervision_schedules
  FOR EACH ROW WHEN (NOT NEW.enabled OR NEW.revision<>OLD.revision)
  EXECUTE FUNCTION oe_supervision_withhold();
CREATE OR REPLACE FUNCTION oe_supervision_stop() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME='principals' THEN
        UPDATE oe_supervision_schedules SET enabled=false,revision=revision+1
            WHERE owner_id=NEW.id AND enabled;
    ELSE
        UPDATE oe_supervision_schedules SET enabled=false,revision=revision+1
            WHERE destination=NEW.id AND enabled;
    END IF;
    RETURN NEW;
END
$$;
CREATE OR REPLACE TRIGGER oe_supervision_owner AFTER UPDATE OF enabled,kind ON principals
    FOR EACH ROW WHEN (NOT NEW.enabled OR NEW.kind<>'admin') EXECUTE FUNCTION oe_supervision_stop();
CREATE OR REPLACE TRIGGER oe_supervision_destination AFTER UPDATE OF enabled ON oe_audit_destinations
    FOR EACH ROW WHEN (NOT NEW.enabled) EXECUTE FUNCTION oe_supervision_stop();
