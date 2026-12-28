-- The request carries an opaque reference, not a credential or grant.
-- Its provenance is the authenticated employee's visibility at submission.
CREATE TABLE task_requested_sources (
    task_id uuid NOT NULL REFERENCES tasks(id),
    citation_id uuid NOT NULL REFERENCES knowledge_passages(id),
    requester_id uuid NOT NULL REFERENCES principals(id),
    binding uuid NOT NULL,
    identity_id uuid REFERENCES knowledge_identities(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(task_id,citation_id)
);
