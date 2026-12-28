CREATE TABLE IF NOT EXISTS oe_saml_settings (
    singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
    id uuid UNIQUE NOT NULL,
    settings jsonb NOT NULL,
    certificate text NOT NULL,
    certificate_expires timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS oe_saml_challenges (
    digest text PRIMARY KEY,
    browser_digest text NOT NULL,
    request_id text NOT NULL UNIQUE,
    config_id uuid NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS oe_saml_consumed (
    digest text PRIMARY KEY,
    expires_at timestamptz NOT NULL
);
CREATE INDEX IF NOT EXISTS oe_saml_consumed_expiry ON oe_saml_consumed(expires_at);
CREATE TABLE IF NOT EXISTS oe_saml_handoffs (
    digest text PRIMARY KEY,
    binding_id uuid NOT NULL REFERENCES oe_saml_bindings(id) ON DELETE CASCADE,
    config_id uuid NOT NULL,
    principal_id uuid NOT NULL REFERENCES principals(id),
    expires_at timestamptz NOT NULL,
    session_end timestamptz NOT NULL
);
CREATE INDEX IF NOT EXISTS oe_saml_pending_person ON oe_saml_handoffs(principal_id);
CREATE TABLE IF NOT EXISTS oe_saml_sessions (
    digest bytea PRIMARY KEY REFERENCES sessions(digest),
    binding_id uuid NOT NULL
);
CREATE INDEX IF NOT EXISTS oe_saml_active_binding ON oe_saml_sessions(binding_id);
CREATE OR REPLACE FUNCTION oe_saml_withdraw() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM oe_saml_handoffs WHERE principal_id=NEW.id;
    UPDATE sessions s SET revoked_at=clock_timestamp()
        FROM oe_saml_sessions e WHERE s.digest=e.digest AND s.principal_id=NEW.id AND s.revoked_at IS NULL;
    RETURN NEW;
END
$$;
CREATE OR REPLACE TRIGGER oe_saml_withdraw AFTER UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled) EXECUTE FUNCTION oe_saml_withdraw();
