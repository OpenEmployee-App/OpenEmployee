-- Existing sign-ins have an expiry but no trustworthy issue time.
ALTER TABLE sessions ADD COLUMN issued_at timestamptz;
ALTER TABLE sessions ALTER COLUMN issued_at SET DEFAULT clock_timestamp();
CREATE INDEX active_sign_ins ON sessions(principal_id,expires_at)
    WHERE revoked_at IS NULL;
