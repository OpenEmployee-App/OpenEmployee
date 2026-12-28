-- A subscription is a wake-up channel, never a source of documents or grants.
ALTER TABLE knowledge_sources
    ADD COLUMN notice_revision bigint NOT NULL DEFAULT 0,
    ADD COLUMN notice_subscription uuid,
    ADD COLUMN notice_source text,
    ADD COLUMN notice_secret bytea,
    ADD COLUMN notice_sequence bigint NOT NULL DEFAULT 0,
    ADD COLUMN notice_last_at timestamptz,
    ADD CHECK ((notice_secret IS NULL) = (notice_subscription IS NULL)),
    ADD CHECK ((notice_secret IS NULL) = (notice_source IS NULL));

CREATE TABLE knowledge_notice_receipts (
    connection_id uuid NOT NULL REFERENCES knowledge_sources(connection_id),
    delivery_hash text NOT NULL,
    payload_hash text NOT NULL,
    sequence bigint NOT NULL,
    received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(connection_id, delivery_hash),
    UNIQUE(connection_id, sequence)
);
CREATE INDEX knowledge_notice_age ON knowledge_notice_receipts(connection_id, received_at);

-- The operator's pause and the safety hold have independent lifetimes.
ALTER TABLE knowledge_collections ADD COLUMN refresh_required boolean NOT NULL DEFAULT false,
    ADD CHECK (NOT refresh_required OR origin='synchronized');
ALTER TABLE knowledge_sync
    ADD COLUMN refresh_pending text NOT NULL DEFAULT 'none'
        CHECK (refresh_pending IN ('none','ordinary','urgent')),
    ADD COLUMN refresh_after timestamptz;

CREATE FUNCTION disarm_knowledge_notice() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE knowledge_sources SET notice_revision=notice_revision+1,
        notice_subscription=NULL,notice_source=NULL,notice_secret=NULL,notice_last_at=NULL
        WHERE connection_id=NEW.id AND notice_subscription IS NOT NULL;
    RETURN NEW;
END $$;
CREATE TRIGGER disarm_knowledge_notice AFTER UPDATE OF enabled ON connections
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled) EXECUTE FUNCTION disarm_knowledge_notice();

-- Apply the hold at the shared disclosure boundary, including dependent
-- views and older readers, even if a previously started read finishes late.
CREATE OR REPLACE VIEW readable_passages AS
SELECT m.principal_id, m.binding, c.id AS collection_id,c.generation,c.origin,c.connection_id,
    o.id AS object_id,o.external_id,r.revision,r.source_revision,r.title,r.authority,r.url,
    r.observed_at,r.effective_from,r.effective_until,r.digest,
    p.id AS citation_id,p.ordinal,p.locator,p.content,p.lexemes
FROM knowledge_members m JOIN principals a ON a.id=m.principal_id AND a.enabled
JOIN knowledge_collections c ON c.id=m.collection_id AND NOT c.paused AND NOT c.refresh_required
JOIN knowledge_objects o ON o.collection_id=c.id AND NOT o.removed
JOIN knowledge_revisions r ON r.object_id=o.id AND r.revision=o.revision
JOIN knowledge_passages p ON p.object_id=o.id AND p.revision=o.revision
WHERE (m.expires_at IS NULL OR m.expires_at>statement_timestamp())
 AND (r.effective_from IS NULL OR r.effective_from<=statement_timestamp())
 AND (r.effective_until IS NULL OR r.effective_until>statement_timestamp())
 AND (c.origin='published' OR (c.origin='synchronized' AND EXISTS(
    SELECT 1 FROM knowledge_object_rights g JOIN connections k ON k.id=c.connection_id AND k.enabled
    JOIN knowledge_sources s ON s.connection_id=k.id
    WHERE g.object_id=o.id AND g.revision=o.revision AND g.principal_id=m.principal_id
      AND g.expires_at>statement_timestamp() AND g.reader_binding=m.binding AND g.collection_generation=c.generation
      AND ((s.anonymous AND g.identity_id IS NULL) OR (NOT s.anonymous AND EXISTS (
        SELECT 1 FROM knowledge_identities i WHERE i.id=g.identity_id AND i.connection_id=c.connection_id
          AND i.principal_id=m.principal_id AND i.revoked_at IS NULL AND i.expires_at>statement_timestamp()
          AND (a.kind='agent' OR EXISTS (SELECT 1 FROM verified_employee_sessions v
              WHERE v.principal_id=a.id AND v.session_id::text=current_setting('openemployee.reader_session',true)))
      )))
 )));
CREATE OR REPLACE VIEW active_delegations AS
SELECT d.*,k.id connection_id,k.provider,k.endpoint,c.external_id,i.secret
FROM knowledge_delegations d
JOIN principals h ON h.id=d.employee_id AND h.enabled
JOIN knowledge_identities i ON i.id=d.identity_id AND i.principal_id=h.id
  AND i.revoked_at IS NULL AND i.expires_at>statement_timestamp()
JOIN knowledge_collections c ON c.id=d.collection_id AND NOT c.paused AND NOT c.refresh_required AND c.generation=d.generation
JOIN connections k ON k.id=c.connection_id AND k.id=i.connection_id AND k.enabled
JOIN knowledge_members m ON m.principal_id=d.employee_id AND m.collection_id=c.id AND m.binding=d.employee_binding
  AND m.can_delegate AND (m.expires_at IS NULL OR m.expires_at>statement_timestamp())
JOIN seats s ON s.id=d.seat_id AND s.role_digest=d.role_digest AND s.policy_revision=d.policy_revision AND s.mode<>'replay'
JOIN principals w ON w.id=s.principal_id AND w.enabled
JOIN knowledge_members g ON g.principal_id=w.id AND g.collection_id=c.id AND g.binding=d.worker_binding
  AND (g.expires_at IS NULL OR g.expires_at>statement_timestamp())
JOIN seat_research r ON r.seat_id=s.id AND r.role_digest=s.role_digest AND r.policy->>'duty'=d.duty
  AND (r.policy->'collections') ? c.id::text
WHERE d.revoked_at IS NULL AND d.expires_at>statement_timestamp()
AND (h.kind='admin' OR s.company_requests OR seat_request_granted(s.id,h.id));
