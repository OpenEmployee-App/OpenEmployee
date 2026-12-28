-- References are not retention holds. Never persist bytes, file names,
-- questions, excerpts or replacement copies in this ledger.
CREATE TABLE IF NOT EXISTS oe_blocked_documents (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    seq bigint UNIQUE NOT NULL REFERENCES history(seq),
    opened_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    task_id uuid NOT NULL REFERENCES tasks(id),
    task_revision bigint NOT NULL,
    seat_id uuid NOT NULL REFERENCES seats(id),
    team_id uuid NOT NULL REFERENCES teams(id),
    review_id uuid NOT NULL,
    revision_id uuid NOT NULL,
    scope_digest bytea NOT NULL,
    policy_revision bigint NOT NULL,
    rules_revision bigint NOT NULL,
    company_revision bigint NOT NULL,
    stream_epoch uuid NOT NULL,
    decision text CHECK(decision IN ('keep_blocked','offer_read')),
    decided_at timestamptz,
    decided_by uuid REFERENCES principals(id),
    admin_revision uuid,
    license_id uuid,
    license_revision bigint,
    reviewer_id uuid REFERENCES principals(id),
    reviewer_revision uuid,
    assignment_id uuid,
    account_revision bigint,
    expires_at timestamptz,
    withdrawn_at timestamptz,
    released_at timestamptz,
    UNIQUE(review_id,policy_revision,stream_epoch),
    CHECK(num_nonnulls(decision,decided_at,decided_by,admin_revision,license_id,license_revision) IN (0,6)),
    CHECK(num_nonnulls(reviewer_id,reviewer_revision,assignment_id,account_revision,expires_at)
        = CASE WHEN decision='offer_read' THEN 5 ELSE 0 END),
    CHECK(reviewer_id IS NULL OR reviewer_id<>decided_by),
    CHECK(num_nonnulls(withdrawn_at,released_at)<=1)
);
CREATE INDEX IF NOT EXISTS oe_blocked_document_reader ON oe_blocked_documents(reviewer_id,seq DESC)
    WHERE decision='offer_read' AND released_at IS NULL AND withdrawn_at IS NULL;

CREATE OR REPLACE VIEW oe_document_review_sources AS
SELECT d.task_id,d.task_revision,d.seat_id,s.team_id,d.id AS review_id,d.revision_id,
       d.policy_revision,r.revision AS rules_revision,
       least(d.expires_at,f.expires_at) AS valid_until,
       sha256(convert_to(jsonb_build_array(d.id,d.revision_id,d.sha256,d.byte_count,d.label,
           d.question,d.issued_by,h.identity_revision,m.assignment_id,f.audience,s.role_digest,
           s.control_revision,extract(epoch FROM d.expires_at),extract(epoch FROM f.expires_at))::text,
           'UTF8')) AS scope_digest
FROM current_document_reviews d
JOIN document_reviews original ON original.id=d.id AND original.specialist_id IS NULL
JOIN artifact_revisions f ON f.id=d.revision_id
JOIN principals h ON h.id=d.issued_by
JOIN seats s ON s.id=d.seat_id
JOIN principals p ON p.id=s.principal_id AND p.enabled
JOIN role_versions v ON v.role=s.role AND v.digest=s.role_digest
JOIN source_rule_sets r ON r.seat_id=s.id
LEFT JOIN memberships m ON m.team_id=s.team_id AND m.principal_id=h.id
WHERE d.report IS NULL AND s.mode<>'replay' AND NOT s.paused AND NOT s.release_pending
  AND v.pack->'capabilities' ? 'document.read' AND lower(d.label) NOT LIKE '%.png'
  AND NOT EXISTS(SELECT FROM task_knowledge_dependencies k WHERE k.task_id=d.task_id);

CREATE OR REPLACE FUNCTION oe_quarantine_document() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO oe_blocked_documents(seq,task_id,task_revision,seat_id,team_id,review_id,revision_id,
        scope_digest,policy_revision,rules_revision,company_revision,stream_epoch)
    SELECT NEW.seq,d.task_id,d.task_revision,d.seat_id,d.team_id,d.review_id,d.revision_id,
        d.scope_digest,d.policy_revision,d.rules_revision,
        coalesce((SELECT max(revision) FROM company_control_versions),0),a.stream_epoch
    FROM oe_document_review_sources d JOIN tasks t ON t.id=d.task_id AND t.state='running'
    JOIN seats s ON s.id=d.seat_id AND s.principal_id=NEW.actor_id
    JOIN oe_audit_retention a ON a.singleton AND NOT a.review_required
    WHERE d.task_id=NEW.task_id ON CONFLICT DO NOTHING;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER oe_quarantine_document_open AFTER INSERT ON history FOR EACH ROW
    WHEN (NEW.event='content.detected' AND NEW.detail->'detections'
        @> '[{"source":"artifact.document","mode":"block"}]'::jsonb)
    EXECUTE FUNCTION oe_quarantine_document();

CREATE OR REPLACE VIEW oe_file_review_targets AS
SELECT x.*,m.assignment_id FROM oe_mail_review_targets x
JOIN memberships m ON m.team_id=x.team_id AND m.principal_id=x.id;

CREATE OR REPLACE VIEW oe_file_case_state AS
SELECT q.*,s.name AS seat_name,d.valid_until,
       CASE WHEN q.released_at IS NOT NULL THEN 'released'
            WHEN q.withdrawn_at IS NOT NULL THEN 'withdrawn'
            WHEN q.decision='keep_blocked' THEN 'kept'
            WHEN q.expires_at<=clock_timestamp() THEN 'expired'
            WHEN d.review_id IS NULL OR t.state<>'waiting' OR t.revision<>q.task_revision
               OR EXISTS(SELECT FROM leases WHERE task_id=q.task_id)
               OR NOT EXISTS(SELECT FROM oe_audit_retention WHERE singleton AND NOT review_required
                            AND stream_epoch=q.stream_epoch)
               OR q.company_revision<>coalesce((SELECT max(revision) FROM company_control_versions),0)
               OR (q.decision='offer_read' AND
                   (a.id IS NULL OR h.id IS NULL OR NOT task_knowledge_readable(q.task_id,h.id)))
            THEN 'stale'
            WHEN q.decision='offer_read' THEN 'offered' ELSE 'pending' END AS status
FROM oe_blocked_documents q
JOIN seats s ON s.id=q.seat_id JOIN tasks t ON t.id=q.task_id
LEFT JOIN oe_document_review_sources d ON d.review_id=q.review_id AND d.revision_id=q.revision_id
    AND d.task_id=q.task_id AND d.task_revision=q.task_revision AND d.seat_id=q.seat_id
    AND d.team_id=q.team_id AND d.scope_digest=q.scope_digest
    AND d.policy_revision=q.policy_revision AND d.rules_revision=q.rules_revision
LEFT JOIN principals a ON a.id=q.decided_by AND a.kind='admin' AND a.enabled AND a.identity_revision=q.admin_revision
LEFT JOIN oe_file_review_targets h ON h.id=q.reviewer_id AND h.team_id=q.team_id
    AND h.assignment_id=q.assignment_id AND h.identity_revision=q.reviewer_revision
    AND h.account_revision=q.account_revision;
