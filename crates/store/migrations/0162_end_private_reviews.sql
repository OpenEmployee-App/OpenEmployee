-- Keep the assignment and its provenance. A private answer is usable only
-- under the personal identity that authorized it, never a replacement.
UPDATE knowledge_delegations d SET revoked_at=i.revoked_at
FROM knowledge_identities i
WHERE i.id=d.identity_id AND i.revoked_at IS NOT NULL AND d.revoked_at IS NULL;

UPDATE task_delegations t
SET report=NULL,source_revision=NULL,expires_at=least(t.expires_at,d.revoked_at)
FROM knowledge_delegations d
WHERE d.id=t.grant_id AND d.revoked_at IS NOT NULL
  AND (t.report IS NOT NULL OR t.expires_at>d.revoked_at);

CREATE INDEX active_delegations_by_identity ON knowledge_delegations(identity_id)
    WHERE revoked_at IS NULL;

CREATE FUNCTION end_identity_delegations() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE knowledge_delegations SET revoked_at=NEW.revoked_at
    WHERE identity_id=NEW.id AND revoked_at IS NULL;
    RETURN NEW;
END $$;
CREATE TRIGGER end_identity_delegations AFTER UPDATE OF revoked_at ON knowledge_identities
    FOR EACH ROW WHEN (OLD.revoked_at IS NULL AND NEW.revoked_at IS NOT NULL)
    EXECUTE FUNCTION end_identity_delegations();

-- Explicit withdrawal, departure and failed renewal use the same boundary.
CREATE FUNCTION end_private_reviews() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE task_delegations SET report=NULL,source_revision=NULL,
        expires_at=least(expires_at,NEW.revoked_at)
    WHERE grant_id=NEW.id;
    RETURN NEW;
END $$;
CREATE TRIGGER end_private_reviews AFTER UPDATE OF revoked_at ON knowledge_delegations
    FOR EACH ROW WHEN (OLD.revoked_at IS NULL AND NEW.revoked_at IS NOT NULL)
    EXECUTE FUNCTION end_private_reviews();
