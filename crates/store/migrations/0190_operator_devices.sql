-- A device is a short, proof-of-possession delegation, never another bearer.
-- Parent sign-out, expiry, passkey changes, and restore end it.
CREATE TABLE operator_devices (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    parent_session uuid NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    challenge bytea UNIQUE NOT NULL CHECK (octet_length(challenge)=32),
    public_key bytea CHECK (octet_length(public_key)=65),
    expires_at timestamptz NOT NULL,
    issued_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    revoked_at timestamptz,
    push_channel text CHECK (push_channel IN ('apns','fcm')),
    push_token bytea,
    CHECK ((push_channel IS NULL) = (push_token IS NULL))
);
CREATE INDEX operator_devices_parent ON operator_devices(parent_session);
CREATE INDEX operator_devices_expiry ON operator_devices(expires_at);
CREATE TABLE operator_request_nonces (
    device_id uuid NOT NULL REFERENCES operator_devices ON DELETE CASCADE,
    nonce uuid NOT NULL,
    PRIMARY KEY (device_id,nonce)
);
CREATE FUNCTION close_operator_devices() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM operator_devices WHERE parent_session=NEW.session_id;
    RETURN NEW;
END
$$;
CREATE TRIGGER revoke_operator_devices AFTER UPDATE OF revoked_at ON sessions
    FOR EACH ROW WHEN (OLD.revoked_at IS NULL AND NEW.revoked_at IS NOT NULL)
    EXECUTE FUNCTION close_operator_devices();
