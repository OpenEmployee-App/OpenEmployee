-- Retain adverse decisions across sign-out and policy changes. Only the
-- opaque device digest and the latest provider observation are needed.
CREATE TABLE IF NOT EXISTS oe_review_devices (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    device_hash text UNIQUE NOT NULL,
    policy_revision bigint NOT NULL,
    observed_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    verdict text NOT NULL CHECK (verdict IN ('compliant','noncompliant','unknown','quarantined')),
    blocked boolean NOT NULL,
    positive_after timestamptz,
    generation bigint NOT NULL DEFAULT 1,
    revision bigint NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS oe_review_sessions (
    session_id uuid PRIMARY KEY REFERENCES sessions(session_id) ON DELETE CASCADE,
    challenge uuid UNIQUE NOT NULL DEFAULT gen_random_uuid(),
    principal_id uuid NOT NULL,
    policy_revision bigint NOT NULL,
    epoch uuid NOT NULL,
    license_id uuid NOT NULL,
    license_revision bigint NOT NULL,
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    device_id uuid REFERENCES oe_review_devices(id),
    generation bigint,
    received_at timestamptz,
    expires_at timestamptz
);
CREATE INDEX IF NOT EXISTS oe_review_sessions_device ON oe_review_sessions(device_id);

-- Older installations have no reliable release time. Once, on upgrade,
-- require a new observation without clearing holds or changing ownership.
DO $$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_attribute WHERE attrelid='oe_review_devices'::regclass
                   AND attname='positive_after' AND NOT attisdropped) THEN
        ALTER TABLE oe_review_devices ADD COLUMN positive_after timestamptz;
        UPDATE oe_review_devices SET positive_after=clock_timestamp();
        UPDATE oe_review_sessions SET challenge=gen_random_uuid(),started_at=clock_timestamp(),
            generation=NULL,received_at=NULL,expires_at=NULL;
    END IF;
END $$;

CREATE TABLE IF NOT EXISTS oe_review_device_owners (
    device_id uuid REFERENCES oe_review_devices(id),
    principal_id uuid NOT NULL,
    PRIMARY KEY(device_id,principal_id)
);
-- The observation was made by the provider, not a human administrator.
CREATE TABLE IF NOT EXISTS oe_review_observations (
    device_id uuid NOT NULL REFERENCES oe_review_devices(id),
    revision bigint NOT NULL,
    policy_revision bigint NOT NULL,
    observed_at timestamptz NOT NULL,
    received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    verdict text NOT NULL,
    blocked boolean NOT NULL,
    PRIMARY KEY(device_id,revision)
);
-- A previous writer did not record this distinction. Leave those rows null.
ALTER TABLE oe_review_observations ADD COLUMN IF NOT EXISTS disposition text
    CHECK (disposition IN ('accepted','containment_only'));

-- A proof is short-lived. Invalidate it even on an early term replacement.
-- This does not remove a device hold or grant a new session.
CREATE OR REPLACE FUNCTION oe_forget_review_sessions() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM oe_review_sessions;
    RETURN NULL;
END $$;
CREATE OR REPLACE TRIGGER oe_review_terms_changed AFTER INSERT OR UPDATE OR DELETE ON oe_entitlements
    FOR EACH ROW EXECUTE FUNCTION oe_forget_review_sessions();

CREATE OR REPLACE FUNCTION oe_review_evidence_until(actor uuid, login uuid, approved timestamptz)
RETURNS timestamptz LANGUAGE plpgsql AS $$
DECLARE
    cutoff timestamptz;
BEGIN
    SELECT least(s.expires_at, b.expires_at, d.expires_at, s.last_used_at + interval '30 minutes')
      INTO cutoff
      FROM sessions s JOIN principals p ON p.id=s.principal_id
      JOIN oe_review_sessions b ON b.session_id=s.session_id AND b.principal_id=p.id
      JOIN oe_review_devices d ON d.id=b.device_id AND d.generation=b.generation
      JOIN oe_audit_retention r ON r.singleton AND r.stream_epoch=b.epoch AND NOT r.review_required
     WHERE s.session_id=login AND p.id=actor AND p.enabled AND s.revoked_at IS NULL
       AND s.passkey_id IS NOT NULL AND local_session_eligible(s)
       AND b.policy_revision=(SELECT max(revision) FROM company_control_versions)
       AND d.policy_revision=b.policy_revision AND d.verdict='compliant' AND NOT d.blocked
       AND b.expires_at IS NOT NULL AND b.received_at<=coalesce(approved,clock_timestamp())
     FOR SHARE OF s,p,b,d,r;
    IF cutoff > clock_timestamp() THEN RETURN cutoff; END IF;
    RETURN NULL;
END $$;
