-- A restored team title is a different appointment. Never infer historical
-- appointments for pending edits or extend a previously approved refresh.
ALTER TABLE knowledge_corrections ADD COLUMN authority_binding jsonb;
UPDATE knowledge_term_rules SET ended_at=clock_timestamp(),outcome='revoked'
    WHERE ended_at IS NULL;
CREATE INDEX knowledge_rule_receipts ON knowledge_corrections(routine_id)
    WHERE routine_id IS NOT NULL AND state='published';

CREATE FUNCTION correction_authority(author_id uuid, edition_id uuid)
RETURNS jsonb LANGUAGE sql STABLE AS $$
    SELECT jsonb_build_array(a.identity_revision,am.assignment_id,
                             b.identity_revision,bm.assignment_id,
                             (SELECT max(revision) FROM company_control_versions))
    FROM seat_handbook_versions v JOIN seats s ON s.id=v.seat_id
    JOIN principals a ON a.id=author_id AND a.enabled
    JOIN principals b ON b.id=v.approved_by AND b.enabled
    LEFT JOIN memberships am ON am.principal_id=a.id AND am.team_id=s.team_id AND am.role='owner'
    LEFT JOIN memberships bm ON bm.principal_id=b.id AND bm.team_id=s.team_id AND bm.role='owner'
    WHERE v.id=edition_id
      AND (a.kind='admin' OR am.assignment_id IS NOT NULL)
      AND (b.kind='admin' OR bm.assignment_id IS NOT NULL)
$$;
