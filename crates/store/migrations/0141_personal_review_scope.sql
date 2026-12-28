-- A worker's service credential and its permission to review an employee's
-- item are different grants. Keep the current membership anchor on upgrade:
-- a delegation already invalidated by an old rotation must stay invalid.
ALTER TABLE knowledge_members ADD COLUMN delegation_binding uuid;
UPDATE knowledge_members SET delegation_binding=binding;
ALTER TABLE knowledge_members ALTER COLUMN delegation_binding SET NOT NULL;

-- A membership grant or reissue stamps both anchors. Migration 69 continues
-- to rotate only binding (and erase cached proof) on a service disconnect.
CREATE FUNCTION stamp_delegation_membership() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.delegation_binding := NEW.binding;
    RETURN NEW;
END
$$;
CREATE TRIGGER stamp_delegation_membership BEFORE INSERT OR UPDATE OF
    can_publish,can_delegate,expires_at ON knowledge_members
    FOR EACH ROW EXECUTE FUNCTION stamp_delegation_membership();

-- Preserve the original employee identity, binding, policy and task rules.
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
JOIN knowledge_members g ON g.principal_id=w.id AND g.collection_id=c.id AND g.delegation_binding=d.worker_binding
  AND (g.expires_at IS NULL OR g.expires_at>statement_timestamp())
JOIN seat_research r ON r.seat_id=s.id AND r.role_digest=s.role_digest AND r.policy->>'duty'=d.duty
  AND (r.policy->'collections') ? c.id::text
WHERE d.revoked_at IS NULL AND d.expires_at>statement_timestamp()
AND (h.kind='admin' OR s.company_requests OR seat_request_granted(s.id,h.id));
