CREATE TABLE artifacts (
    id uuid PRIMARY KEY,
    task_id uuid NOT NULL REFERENCES tasks(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    label text NOT NULL,
    created_by uuid NOT NULL REFERENCES principals(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE artifact_revisions (
    id uuid PRIMARY KEY,
    artifact_id uuid NOT NULL REFERENCES artifacts(id),
    prior_revision uuid REFERENCES artifact_revisions(id),
    sha256 text NOT NULL CHECK (length(sha256)=64),
    byte_count bigint NOT NULL CHECK (byte_count>0),
    audience text NOT NULL DEFAULT 'draft' CHECK (audience IN ('draft','team','requester')),
    published_by uuid REFERENCES principals(id),
    published_at timestamptz,
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((audience='draft' AND published_at IS NULL AND published_by IS NULL) OR
        (audience<>'draft' AND published_at IS NOT NULL AND published_by IS NOT NULL))
);
CREATE INDEX artifact_task ON artifacts(task_id,created_at);
CREATE INDEX artifact_versions ON artifact_revisions(artifact_id,created_at DESC);
