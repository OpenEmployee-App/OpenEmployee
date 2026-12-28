-- The original brief and each revision stay local to the setup editor. No
-- draft is a published pack, a seat grant or a successful replay check.
CREATE TABLE onboarding_sessions (
    id uuid PRIMARY KEY,
    editor_id uuid NOT NULL REFERENCES principals(id),
    team_id uuid NOT NULL REFERENCES teams(id),
    create_key uuid NOT NULL,
    brief_digest text NOT NULL,
    revision bigint NOT NULL DEFAULT 1 CHECK (revision>0),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(editor_id,create_key)
);
CREATE INDEX onboarding_editor ON onboarding_sessions(editor_id,updated_at DESC,id);
CREATE TABLE onboarding_revisions (
    session_id uuid NOT NULL REFERENCES onboarding_sessions(id),
    revision bigint NOT NULL CHECK (revision>0),
    request_id uuid NOT NULL,
    change_kind text NOT NULL CHECK(change_kind IN ('create','recommend','answer','draft','correct')),
    profile_id uuid REFERENCES model_profiles(id),
    state jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (session_id,revision),
    UNIQUE(session_id,request_id),
    CHECK ((change_kind IN ('recommend','draft')) = (profile_id IS NOT NULL))
);
-- A failed or orphaned call must not wedge the interview. The next explicit
-- retry can claim an expired slot; the original response loses its fence.
CREATE TABLE onboarding_inference (
    session_id uuid PRIMARY KEY REFERENCES onboarding_sessions(id),
    revision bigint NOT NULL,
    request_id uuid NOT NULL,
    deadline timestamptz NOT NULL,
    FOREIGN KEY(session_id,revision) REFERENCES onboarding_revisions(session_id,revision)
);
