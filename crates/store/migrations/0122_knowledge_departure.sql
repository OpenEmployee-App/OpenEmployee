-- Keep creator IDs as historical provenance, not a way for a reinstated
-- account to mint a fresh reader grant. Other readers keep their bindings.
ALTER TABLE knowledge_collections ADD COLUMN owner_withdrawn_at timestamptz;
ALTER TABLE knowledge_sources ADD COLUMN owner_withdrawn_at timestamptz;
CREATE INDEX knowledge_collection_authority ON knowledge_collections(owner_id)
    WHERE owner_withdrawn_at IS NULL;
CREATE INDEX knowledge_source_authority ON knowledge_sources(owner_id)
    WHERE owner_withdrawn_at IS NULL;

CREATE FUNCTION withdraw_knowledge_membership() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM knowledge_members WHERE principal_id=OLD.id;
    UPDATE knowledge_collections SET owner_withdrawn_at=clock_timestamp()
        WHERE owner_id=OLD.id AND owner_withdrawn_at IS NULL;
    UPDATE knowledge_sources SET owner_withdrawn_at=clock_timestamp()
        WHERE owner_id=OLD.id AND owner_withdrawn_at IS NULL;
    RETURN NEW;
END
$$;
CREATE TRIGGER knowledge_membership_departure AFTER UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled AND OLD.kind IN ('admin','employee'))
    EXECUTE FUNCTION withdraw_knowledge_membership();

-- Retire grants left behind by a previous installation. A directory may
-- already have restored the account; retain explicit grants made since the
-- last recorded departure, never grants inferred from the person's name.
CREATE TEMP TABLE oe_departed_knowledge_readers ON COMMIT DROP AS
    WITH departure AS (
        SELECT detail->>'id' AS person, max(at) AS ended_at FROM history
        WHERE event='scim.employee_activation_changed' AND detail->>'active'='false'
        GROUP BY detail->>'id'
    )
    SELECT p.id, CASE WHEN p.enabled THEN d.ended_at ELSE clock_timestamp() END AS ended_at
    FROM principals p LEFT JOIN departure d ON d.person=p.id::text
    WHERE p.kind IN ('admin','employee') AND (NOT p.enabled OR d.ended_at IS NOT NULL);

DELETE FROM knowledge_members m USING oe_departed_knowledge_readers d, knowledge_collections c
WHERE m.principal_id=d.id AND c.id=m.collection_id AND c.created_at<=d.ended_at
  AND NOT EXISTS(SELECT 1 FROM history h WHERE h.event='knowledge.access_changed'
      AND h.detail->>'principal'=m.principal_id::text AND h.detail->>'collection'=m.collection_id::text
      AND h.at>d.ended_at);
UPDATE knowledge_collections c SET owner_withdrawn_at=d.ended_at FROM oe_departed_knowledge_readers d
    WHERE c.owner_id=d.id AND c.created_at<=d.ended_at;
UPDATE knowledge_sources s SET owner_withdrawn_at=d.ended_at FROM oe_departed_knowledge_readers d
    WHERE s.owner_id=d.id AND s.created_at<=d.ended_at;
