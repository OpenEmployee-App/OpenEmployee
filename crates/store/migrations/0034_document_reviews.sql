CREATE TABLE document_reviews (
    id uuid PRIMARY KEY,
    task_id uuid NOT NULL REFERENCES tasks(id),
    task_revision bigint NOT NULL,
    seat_id uuid NOT NULL REFERENCES seats(id),
    policy_revision bigint NOT NULL,
    revision_id uuid NOT NULL REFERENCES artifact_revisions(id),
    issued_by uuid NOT NULL REFERENCES principals(id),
    question text NOT NULL,
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    model_id uuid REFERENCES model_profiles(id),
    report text,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (task_id, task_revision)
);
CREATE INDEX document_expiry ON document_reviews(expires_at) WHERE revoked_at IS NULL;

CREATE VIEW current_document_reviews AS
    SELECT d.*,a.label,r.sha256,r.byte_count FROM document_reviews d
    JOIN tasks t ON t.id=d.task_id AND t.seat_id=d.seat_id AND t.revision=d.task_revision
    JOIN seats s ON s.id=d.seat_id AND s.policy_revision=d.policy_revision
    JOIN artifact_revisions r ON r.id=d.revision_id AND r.expires_at>clock_timestamp()
    JOIN artifacts a ON a.id=r.artifact_id AND a.task_id=t.id AND a.seat_id=s.id
    JOIN principals p ON p.id=d.issued_by AND p.enabled
    WHERE d.revoked_at IS NULL AND d.expires_at>clock_timestamp()
      AND (p.kind='admin' OR EXISTS(SELECT 1 FROM memberships m WHERE m.team_id=s.team_id
           AND m.principal_id=p.id AND m.role IN ('owner','reviewer')));
