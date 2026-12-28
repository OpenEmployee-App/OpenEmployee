CREATE TABLE IF NOT EXISTS oe_interview_invitations (
    id uuid PRIMARY KEY,
    session_id uuid NOT NULL REFERENCES onboarding_sessions(id),
    participant_id uuid NOT NULL REFERENCES principals(id),
    granted_by uuid NOT NULL REFERENCES principals(id),
    source_bindings jsonb NOT NULL,
    permission text NOT NULL CHECK (permission IN ('coauthor','reviewer','publisher')),
    granted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    CHECK (granted_by<>participant_id)
);
CREATE UNIQUE INDEX IF NOT EXISTS oe_current_interview_invite
    ON oe_interview_invitations(session_id,participant_id) WHERE revoked_at IS NULL;
CREATE INDEX IF NOT EXISTS oe_invites_for_person
    ON oe_interview_invitations(participant_id,expires_at) WHERE revoked_at IS NULL;
-- Give a scoped writer its own permission. During a rolling upgrade an
-- older API must not interpret a restricted invitation as full coauthorship.
ALTER TABLE oe_interview_invitations ADD COLUMN IF NOT EXISTS topics jsonb;
ALTER TABLE oe_interview_invitations ADD COLUMN IF NOT EXISTS participant_revision uuid;
ALTER TABLE oe_interview_invitations ADD COLUMN IF NOT EXISTS editor_revision uuid;
DO $$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_constraint WHERE conrelid='oe_interview_invitations'::regclass
                    AND conname='oe_interview_topic_access') THEN
        ALTER TABLE oe_interview_invitations DROP CONSTRAINT IF EXISTS oe_interview_invitations_permission_check;
        ALTER TABLE oe_interview_invitations ADD CONSTRAINT oe_interview_topic_access CHECK (
            (permission IN ('coauthor','reviewer','publisher') AND topics IS NULL)
            OR (permission='subject_expert' AND topics IS NOT NULL AND jsonb_typeof(topics)='array'
                AND jsonb_array_length(topics) BETWEEN 1 AND 11
                AND participant_revision IS NOT NULL AND editor_revision IS NOT NULL));
    END IF;
END $$;
-- Older replicas return a complete workbook for every invitation they can
-- resolve. Never put a question-only grant in their lookup table.
CREATE TABLE IF NOT EXISTS oe_interview_question_grants (
    id uuid PRIMARY KEY,
    session_id uuid NOT NULL REFERENCES onboarding_sessions(id),
    participant_id uuid NOT NULL REFERENCES principals(id),
    granted_by uuid NOT NULL REFERENCES principals(id),
    source_bindings jsonb NOT NULL,
    permission text NOT NULL CHECK (permission='question_expert'),
    granted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    topics jsonb NOT NULL CHECK(jsonb_typeof(topics)='array' AND jsonb_array_length(topics) BETWEEN 1 AND 8),
    participant_revision uuid NOT NULL,
    editor_revision uuid NOT NULL,
    CHECK(granted_by<>participant_id)
);
CREATE UNIQUE INDEX IF NOT EXISTS oe_current_question_grant
    ON oe_interview_question_grants(session_id,participant_id) WHERE revoked_at IS NULL;
CREATE INDEX IF NOT EXISTS oe_questions_for_person
    ON oe_interview_question_grants(participant_id,expires_at) WHERE revoked_at IS NULL;
CREATE OR REPLACE VIEW oe_interview_access AS
    SELECT id,session_id,participant_id,granted_by,source_bindings,permission,expires_at,
           revoked_at,topics,participant_revision,editor_revision FROM oe_interview_invitations
    UNION ALL
    SELECT id,session_id,participant_id,granted_by,source_bindings,permission,expires_at,
           revoked_at,topics,participant_revision,editor_revision FROM oe_interview_question_grants;

-- Writers on all versions already hold the interview row lock. Keep the
-- single-invitation rule even if an earlier replica handles the next request.
CREATE OR REPLACE FUNCTION oe_interview_invite_available() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS(SELECT 1 FROM oe_interview_access WHERE session_id=NEW.session_id
            AND participant_id=NEW.participant_id AND revoked_at IS NULL AND expires_at>clock_timestamp()) THEN
        RETURN NULL;
    END IF;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER oe_interview_invite_available BEFORE INSERT ON oe_interview_invitations
    FOR EACH ROW EXECUTE FUNCTION oe_interview_invite_available();
CREATE OR REPLACE TRIGGER oe_interview_questions_available BEFORE INSERT ON oe_interview_question_grants
    FOR EACH ROW EXECUTE FUNCTION oe_interview_invite_available();
CREATE TABLE IF NOT EXISTS oe_interview_history (
    seq bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    session_id uuid NOT NULL,
    revision bigint NOT NULL,
    actor_id uuid NOT NULL REFERENCES principals(id),
    invitation_id uuid REFERENCES oe_interview_invitations(id),
    request_id uuid NOT NULL,
    event text NOT NULL CHECK (event IN ('invited','revoked','answered','corrected','approved','changes_requested','published')),
    note text,
    role_digest text,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(session_id,request_id),
    FOREIGN KEY(session_id,revision) REFERENCES onboarding_revisions(session_id,revision)
);
CREATE INDEX IF NOT EXISTS oe_interview_activity
    ON oe_interview_history(session_id,revision,seq DESC);
ALTER TABLE oe_interview_history ADD COLUMN IF NOT EXISTS question_grant_id uuid
    REFERENCES oe_interview_question_grants(id) CHECK (invitation_id IS NULL OR question_grant_id IS NULL);
CREATE UNIQUE INDEX IF NOT EXISTS oe_interview_published
    ON oe_interview_history(session_id,revision) WHERE event='published';
