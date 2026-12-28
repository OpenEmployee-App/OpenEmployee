-- Revalidation is tied to the actual reader and the exact current version.
-- The indexing account can never be substituted for a reader.
ALTER TABLE knowledge_object_rights
    ADD COLUMN identity_id uuid REFERENCES knowledge_identities(id),
    ADD COLUMN confirming uuid,
    ADD COLUMN reader_binding uuid,
    ADD COLUMN collection_generation bigint;
ALTER TABLE approvals ADD COLUMN reviewer_session uuid;
ALTER TABLE knowledge_processor_scopes ADD COLUMN reader_session uuid;

CREATE OR REPLACE VIEW readable_passages AS
SELECT m.principal_id, m.binding, c.id AS collection_id,c.generation,c.origin,c.connection_id,
    o.id AS object_id,o.external_id,r.revision,r.source_revision,r.title,r.authority,r.url,
    r.observed_at,r.effective_from,r.effective_until,r.digest,
    p.id AS citation_id,p.ordinal,p.locator,p.content,p.lexemes
FROM knowledge_members m JOIN principals a ON a.id=m.principal_id AND a.enabled
JOIN knowledge_collections c ON c.id=m.collection_id AND NOT c.paused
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

-- Changing app accounts must not re-enable a prior action approval even
-- when both accounts can see the same source revision.
CREATE FUNCTION forget_source_proof() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM knowledge_object_rights WHERE identity_id=OLD.id;
    UPDATE knowledge_members m SET binding=gen_random_uuid()
    FROM knowledge_collections c WHERE m.collection_id=c.id AND c.connection_id=OLD.connection_id
        AND m.principal_id=OLD.principal_id;
    RETURN NEW;
END $$;
CREATE TRIGGER forget_source_identity AFTER UPDATE OF revoked_at ON knowledge_identities
    FOR EACH ROW WHEN (OLD.revoked_at IS NULL AND NEW.revoked_at IS NOT NULL)
    EXECUTE FUNCTION forget_source_proof();
CREATE INDEX proof_by_identity ON knowledge_object_rights(identity_id);
