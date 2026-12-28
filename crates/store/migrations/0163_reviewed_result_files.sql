-- An outcome may identify one already published file. Legacy text never
-- implies a file selection, a different audience or a delivery request.
CREATE TABLE reviewed_result_files (
    task_id uuid PRIMARY KEY REFERENCES task_outcomes(task_id) ON DELETE CASCADE,
    task_revision bigint NOT NULL,
    revision_id uuid NOT NULL REFERENCES artifact_revisions(id),
    sha256 text NOT NULL CHECK (length(sha256)=64),
    requester_id uuid NOT NULL REFERENCES principals(id),
    reviewer_id uuid NOT NULL REFERENCES principals(id),
    destination text NOT NULL CHECK (destination IN ('desk','slack','teams')),
    approval_digest text NOT NULL CHECK (length(approval_digest)=64),
    reviewed_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
