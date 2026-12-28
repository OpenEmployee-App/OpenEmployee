-- One human authorization is one bounded room visit. No media tokens or
-- LiveKit signing material are stored in the control database.
CREATE TABLE meeting_visits (
    id uuid PRIMARY KEY,
    task_id uuid NOT NULL REFERENCES tasks(id),
    task_revision bigint NOT NULL,
    seat_id uuid NOT NULL REFERENCES seats(id),
    principal_id uuid NOT NULL REFERENCES principals(id),
    team_id uuid NOT NULL REFERENCES teams(id),
    control_revision bigint NOT NULL,
    policy_revision bigint NOT NULL,
    role_digest text NOT NULL,
    approved_by uuid NOT NULL REFERENCES principals(id),
    approving_session uuid NOT NULL,
    origin text NOT NULL,
    room text NOT NULL CHECK (octet_length(room) BETWEEN 1 AND 128),
    listen boolean NOT NULL,
    speak boolean NOT NULL,
    transcript_seconds integer NOT NULL CHECK (transcript_seconds BETWEEN 0 AND 300),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    started_at timestamptz,
    ended_at timestamptz,
    revoked_at timestamptz,
    CHECK (listen OR speak),
    CHECK (listen OR transcript_seconds=0)
);
CREATE INDEX meeting_visits_by_task ON meeting_visits(task_id,created_at DESC);
CREATE UNIQUE INDEX meeting_active_seat ON meeting_visits(seat_id)
    WHERE ended_at IS NULL AND revoked_at IS NULL;
CREATE VIEW meeting_reservations AS
    SELECT seat_id FROM meeting_visits
    WHERE ended_at IS NULL AND revoked_at IS NULL AND expires_at>statement_timestamp();

CREATE TABLE meeting_transcripts (
    id uuid PRIMARY KEY,
    visit_id uuid NOT NULL REFERENCES meeting_visits(id),
    ciphertext bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL
);
CREATE INDEX meeting_segments ON meeting_transcripts(visit_id, created_at);
CREATE INDEX meeting_transcript_expiry ON meeting_transcripts(expires_at);

-- Restoring a team appointment later is not a fresh approval.
CREATE FUNCTION end_departed_meetings() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.role='owner' AND (TG_OP='DELETE' OR NEW.role IS DISTINCT FROM OLD.role) THEN
        WITH withdrawn AS (
            UPDATE meeting_visits SET revoked_at=clock_timestamp()
             WHERE approved_by=OLD.principal_id AND team_id=OLD.team_id
               AND ended_at IS NULL AND revoked_at IS NULL RETURNING id
        )
        DELETE FROM meeting_transcripts WHERE visit_id IN (SELECT id FROM withdrawn);
    END IF;
    RETURN NULL;
END;
$$;
CREATE TRIGGER end_owner_meetings AFTER UPDATE OF role OR DELETE ON memberships
    FOR EACH ROW EXECUTE FUNCTION end_departed_meetings();
