-- Preserve a sequence marker when the audit copy expires. Operational
-- history, task streams and the receiver receipt ledger are separate.
CREATE TABLE IF NOT EXISTS oe_audit_retention (
    singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
    stream_epoch uuid NOT NULL DEFAULT gen_random_uuid(),
    initial_epoch uuid NOT NULL,
    revision bigint NOT NULL DEFAULT 0,
    review_required boolean NOT NULL DEFAULT false,
    identity_days int CHECK(identity_days BETWEEN 1 AND 36500),
    work_days int CHECK(work_days BETWEEN 1 AND 36500),
    company_days int CHECK(company_days BETWEEN 1 AND 36500),
    owner_id uuid REFERENCES principals(id),
    reference text,
    last_at timestamptz,
    next_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE IF NOT EXISTS oe_audit_evidence (
    seq bigint PRIMARY KEY REFERENCES history(seq),
    event_id uuid UNIQUE DEFAULT gen_random_uuid(),
    stream_epoch uuid,
    class text CHECK(class IN ('identity','work','company')),
    actor_id uuid,
    task_id uuid,
    event text,
    at timestamptz,
    recorded_at timestamptz DEFAULT clock_timestamp(),
    retired_at timestamptz,
    CHECK ((retired_at IS NOT NULL AND event_id IS NULL AND stream_epoch IS NULL AND class IS NULL
           AND actor_id IS NULL AND task_id IS NULL AND event IS NULL AND at IS NULL AND recorded_at IS NULL)
        OR (retired_at IS NULL AND event_id IS NOT NULL AND stream_epoch IS NOT NULL AND class IS NOT NULL
            AND actor_id IS NOT NULL AND event IS NOT NULL AND at IS NOT NULL AND recorded_at IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS oe_audit_lifetime ON oe_audit_evidence(at,seq) WHERE retired_at IS NULL;
CREATE INDEX IF NOT EXISTS oe_audit_retained ON oe_audit_evidence(seq) WHERE retired_at IS NULL;

CREATE TABLE IF NOT EXISTS oe_audit_holds (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    reference text NOT NULL,
    first_seq bigint NOT NULL CHECK(first_seq>0),
    last_seq bigint NOT NULL CHECK(last_seq>=first_seq),
    class text CHECK(class IN ('identity','work','company')),
    actor_id uuid,
    task_id uuid,
    placed_by uuid NOT NULL REFERENCES principals(id),
    placed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    released_by uuid REFERENCES principals(id),
    released_at timestamptz,
    release_reference text,
    CHECK ((released_by IS NULL)=(released_at IS NULL) AND (released_at IS NULL)=(release_reference IS NULL))
);
CREATE INDEX IF NOT EXISTS oe_audit_held ON oe_audit_holds(first_seq,last_seq) WHERE released_at IS NULL;
CREATE TABLE IF NOT EXISTS oe_audit_release_reviews (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    session_id uuid NOT NULL REFERENCES sessions(session_id),
    hold_id uuid NOT NULL REFERENCES oe_audit_holds(id),
    revision bigint NOT NULL,
    records bigint NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT clock_timestamp()+interval '5 minutes',
    UNIQUE(session_id,hold_id)
);
-- Reviews issued by earlier versions have no verified entitlement binding.
-- Discard only those temporary confirmations, never the underlying holds.
ALTER TABLE oe_audit_release_reviews
    ADD COLUMN IF NOT EXISTS license_id uuid,
    ADD COLUMN IF NOT EXISTS license_revision bigint;
DELETE FROM oe_audit_release_reviews WHERE license_id IS NULL OR license_revision IS NULL;
ALTER TABLE oe_audit_release_reviews
    ALTER COLUMN license_id SET NOT NULL,
    ALTER COLUMN license_revision SET NOT NULL;
CREATE OR REPLACE FUNCTION oe_audit_class(name text,task uuid) RETURNS text LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE WHEN task IS NOT NULL THEN 'work'
        WHEN split_part(name,'.',1) IN ('identity','oidc','scim','saml') OR name='employee.session_issued'
          THEN 'identity' ELSE 'company' END
$$;
CREATE OR REPLACE FUNCTION oe_audit_capture() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO oe_audit_evidence(seq,stream_epoch,class,actor_id,task_id,event,at)
        SELECT NEW.seq,stream_epoch,oe_audit_class(NEW.event,NEW.task_id),NEW.actor_id,NEW.task_id,NEW.event,NEW.at
        FROM oe_audit_retention WHERE singleton;
    IF NOT FOUND THEN RAISE EXCEPTION 'missing organization audit stream'; END IF;
    RETURN NEW;
END
$$;

-- Install once under the Enterprise schema lock. Creating the trigger
-- excludes concurrent history writers while the preexisting rows are copied.
DO $$
BEGIN
    INSERT INTO oe_audit_retention(singleton,initial_epoch,stream_epoch)
      SELECT true,epoch,epoch FROM (SELECT gen_random_uuid() epoch) first_stream
      ON CONFLICT DO NOTHING;
    IF FOUND THEN
        CREATE TRIGGER oe_audit_project AFTER INSERT ON history
          FOR EACH ROW EXECUTE FUNCTION oe_audit_capture();
        INSERT INTO oe_audit_evidence(seq,stream_epoch,class,actor_id,task_id,event,at)
          SELECT h.seq,s.stream_epoch,oe_audit_class(h.event,h.task_id),h.actor_id,h.task_id,h.event,h.at
            FROM history h CROSS JOIN oe_audit_retention s;
    END IF;
END
$$;

CREATE OR REPLACE VIEW oe_audit_protection AS
SELECT e.seq,e.class,e.at,e.at < statement_timestamp()-make_interval(hours=>24*
       CASE e.class WHEN 'identity' THEN p.identity_days WHEN 'work' THEN p.work_days ELSE p.company_days END) expired,
       EXISTS(SELECT FROM oe_audit_holds h
         WHERE h.released_at IS NULL AND e.seq BETWEEN h.first_seq AND h.last_seq
           AND (h.class IS NULL OR h.class=e.class) AND (h.actor_id IS NULL OR h.actor_id=e.actor_id)
           AND (h.task_id IS NULL OR h.task_id=e.task_id)) held,
       EXISTS(SELECT FROM oe_audit_destinations d
         WHERE d.first_seq<=e.seq AND NOT EXISTS(SELECT FROM oe_audit_deliveries r
          WHERE r.destination=d.id AND r.seq=e.seq AND r.delivered_at IS NOT NULL)) missing
  FROM oe_audit_evidence e CROSS JOIN oe_audit_retention p
 WHERE e.retired_at IS NULL;
