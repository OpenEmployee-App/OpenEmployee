-- Bind a portable duty to an independently approved local research scope.
ALTER TABLE seat_discovery
    ADD COLUMN activation uuid NOT NULL DEFAULT gen_random_uuid(),
    ADD COLUMN collection_id uuid REFERENCES knowledge_collections,
    ADD COLUMN worker_binding uuid,
    ADD COLUMN editor_binding uuid,
    ADD COLUMN research_revision bigint,
    ADD CHECK (num_nonnulls(collection_id,worker_binding,editor_binding,research_revision) IN (0,4));

-- Losing team ownership invalidates the opt-in even after reappointment.
CREATE FUNCTION withdraw_procedure_discovery() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM seat_discovery d USING seats s
    WHERE d.seat_id=s.id AND d.collection_id IS NOT NULL
      AND s.team_id=OLD.team_id AND d.enabled_by=OLD.principal_id;
    RETURN NULL;
END $$;
CREATE TRIGGER revoke_procedure_discovery_on_departure AFTER DELETE ON memberships
    FOR EACH ROW WHEN (OLD.role='owner') EXECUTE FUNCTION withdraw_procedure_discovery();
CREATE TRIGGER revoke_procedure_discovery_on_change AFTER UPDATE ON memberships
    FOR EACH ROW WHEN (OLD.role='owner' AND OLD IS DISTINCT FROM NEW)
    EXECUTE FUNCTION withdraw_procedure_discovery();

ALTER TABLE discovered_work
    ALTER COLUMN commitment_id DROP NOT NULL,
    ALTER COLUMN commitment_revision DROP NOT NULL,
    ADD COLUMN procedure_id uuid,
    ADD COLUMN procedure_revision bigint,
    ADD COLUMN activation uuid,
    ADD FOREIGN KEY (procedure_id,procedure_revision) REFERENCES knowledge_revisions(object_id,revision),
    ADD CHECK (
        (commitment_id IS NOT NULL AND commitment_revision IS NOT NULL
         AND num_nonnulls(procedure_id,procedure_revision,activation)=0)
        OR (commitment_id IS NULL AND commitment_revision IS NULL
            AND num_nonnulls(procedure_id,procedure_revision,activation)=3)
    );
CREATE UNIQUE INDEX one_procedure_review_per_seat
    ON discovered_work(seat_id,procedure_id,procedure_revision) WHERE procedure_id IS NOT NULL;
CREATE INDEX recent_published_procedures ON knowledge_revisions(observed_at,object_id,revision)
    WHERE authority='procedure';

-- One scope for opt-in, current status and each use. Neither a team role
-- nor an administrator account can substitute for either reader grant.
CREATE VIEW procedure_discovery_choices AS
    SELECT s.id AS seat_id,s.principal_id,h.id AS editor_id,c.id AS collection_id,
        c.label AS name,w.binding AS worker_binding,e.binding AS editor_binding,
        r.revision AS research_revision,s.role_digest
    FROM seats s JOIN principals a ON a.id=s.principal_id AND a.enabled
    JOIN role_versions v ON v.role=s.role AND v.digest=s.role_digest
    JOIN seat_research r ON r.seat_id=s.id AND r.role_digest=s.role_digest
    JOIN knowledge_members w ON w.principal_id=s.principal_id
    JOIN knowledge_collections c ON c.id=w.collection_id
    JOIN knowledge_members e ON e.collection_id=c.id
    JOIN principals h ON h.id=e.principal_id AND h.enabled
    WHERE s.mode<>'replay' AND v.pack->'discovery'->>'source'='procedure_changes'
      AND r.policy->>'duty'=v.pack->'discovery'->>'duty'
      AND r.policy->'collections' ? c.id::text
      AND c.origin='published' AND NOT c.paused AND NOT c.refresh_required AND c.owner_withdrawn_at IS NULL
      AND (w.expires_at IS NULL OR w.expires_at>statement_timestamp())
      AND (e.expires_at IS NULL OR e.expires_at>statement_timestamp())
      AND (h.kind='admin' OR (h.kind='employee' AND EXISTS(
          SELECT FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=h.id AND m.role='owner')));
CREATE VIEW active_procedure_discovery AS
    SELECT p.*,d.activation FROM procedure_discovery_choices p
    JOIN seat_discovery d USING(seat_id,role_digest,collection_id,worker_binding,editor_binding,research_revision)
    WHERE d.enabled_by=p.editor_id;
