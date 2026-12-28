CREATE TABLE external_delivery (
    singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
    id uuid NOT NULL UNIQUE,
    endpoint text NOT NULL,
    secret bytea
);

CREATE TABLE artifact_links (
    id uuid PRIMARY KEY,
    revision_id uuid NOT NULL REFERENCES artifact_revisions(id),
    requested_by uuid NOT NULL REFERENCES principals(id),
    token_hash text UNIQUE NOT NULL,
    recipient text NOT NULL,
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    code_hash text,
    code_expires_at timestamptz,
    challenge_at timestamptz,
    challenges integer NOT NULL DEFAULT 0,
    guesses integer NOT NULL DEFAULT 0
);
