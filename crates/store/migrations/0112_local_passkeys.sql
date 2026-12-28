-- An account stays enrolled through restore, suspension and recovery. An
-- absent or disabled credential cannot re-enable ordinary token access.
CREATE TABLE local_passkey_accounts (
    principal_id uuid PRIMARY KEY REFERENCES principals(id),
    user_handle uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    origin text NOT NULL,
    revision bigint NOT NULL DEFAULT 1,
    require_oidc boolean NOT NULL,
    suspended boolean NOT NULL DEFAULT false
);
CREATE TABLE local_passkeys (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    principal_id uuid NOT NULL REFERENCES local_passkey_accounts(principal_id),
    credential_id bytea NOT NULL UNIQUE,
    credential jsonb NOT NULL,
    label text NOT NULL,
    added_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    last_used_at timestamptz,
    UNIQUE(principal_id,id)
);
ALTER TABLE sessions
    ADD COLUMN passkey_id uuid,
    ADD COLUMN passkey_parent uuid REFERENCES sessions(session_id),
    ADD COLUMN last_used_at timestamptz;
CREATE INDEX sessions_passkey_parent ON sessions(passkey_parent) WHERE passkey_parent IS NOT NULL;
CREATE TABLE local_passkey_recovery (
    digest bytea PRIMARY KEY CHECK (octet_length(digest)=32),
    principal_id uuid NOT NULL REFERENCES local_passkey_accounts(principal_id),
    expires_at timestamptz
);
CREATE TABLE local_passkey_invitations (
    principal_id uuid PRIMARY KEY REFERENCES principals(id),
    origin text NOT NULL,
    digest bytea UNIQUE NOT NULL CHECK (octet_length(digest)=32),
    expires_at timestamptz NOT NULL DEFAULT clock_timestamp()+interval '10 minutes'
);
CREATE TABLE local_passkey_challenges (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    origin text NOT NULL,
    purpose text NOT NULL CHECK (purpose IN ('register','login','recover')),
    principal_id uuid REFERENCES principals(id),
    session_id uuid REFERENCES sessions(session_id),
    account_revision bigint,
    state jsonb NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT clock_timestamp()+interval '3 minutes'
);
CREATE INDEX local_passkey_challenges_expiry ON local_passkey_challenges(expires_at);
CREATE TABLE local_passkey_limits (
    purpose text PRIMARY KEY,
    starts_at timestamptz NOT NULL,
    attempts int NOT NULL
);

CREATE FUNCTION local_passkey_suspend() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE local_passkey_accounts SET revision=revision+1,suspended=true
       WHERE principal_id=NEW.id;
    DELETE FROM local_passkey_recovery WHERE principal_id=NEW.id;
    DELETE FROM local_passkey_invitations WHERE principal_id=NEW.id;
    DELETE FROM local_passkey_challenges WHERE principal_id=NEW.id;
    UPDATE sessions SET revoked_at=clock_timestamp()
       WHERE principal_id=NEW.id AND passkey_id IS NOT NULL AND revoked_at IS NULL;
    RETURN NEW;
END
$$;
CREATE TRIGGER local_passkey_suspend AFTER UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled) EXECUTE FUNCTION local_passkey_suspend();

-- A company IdP session may be shorter than the passkey browser session,
-- and revocation by the commercial extension must take effect in Core.
CREATE FUNCTION local_passkey_close_children() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE sessions SET revoked_at=clock_timestamp()
        WHERE passkey_parent=NEW.session_id AND revoked_at IS NULL;
    RETURN NEW;
END
$$;
CREATE TRIGGER local_passkey_close_children AFTER UPDATE OF revoked_at ON sessions
    FOR EACH ROW WHEN (OLD.revoked_at IS NULL AND NEW.revoked_at IS NOT NULL)
    EXECUTE FUNCTION local_passkey_close_children();

CREATE FUNCTION local_session_eligible(s sessions) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN s.passkey_id IS NULL THEN
        NOT EXISTS(SELECT 1 FROM local_passkey_accounts a WHERE a.principal_id=s.principal_id)
    ELSE
        s.last_used_at>statement_timestamp()-interval '30 minutes'
        AND EXISTS(SELECT 1 FROM local_passkeys k JOIN local_passkey_accounts a USING(principal_id)
            WHERE k.principal_id=s.principal_id AND k.id=s.passkey_id AND NOT a.suspended
                AND (NOT a.require_oidc OR s.passkey_parent IS NOT NULL))
    END
$$;

CREATE OR REPLACE VIEW verified_employee_sessions AS
SELECT s.principal_id,s.session_id,s.expires_at FROM sessions s
JOIN principals p ON p.id=s.principal_id AND p.enabled AND p.kind IN ('admin','employee')
WHERE s.revoked_at IS NULL AND s.expires_at>statement_timestamp() AND local_session_eligible(s) AND (
    s.proof_kind='oidc' OR (s.proof_kind='chat' AND EXISTS(
       SELECT 1 FROM chat_actor_directory a JOIN connections c ON c.id=a.connection_id AND c.enabled
       WHERE a.connection_id=s.proof_connection AND c.provider=a.provider
       AND a.external_actor=s.proof_actor AND a.realm=s.proof_realm AND a.employee_id=p.id
    )));
