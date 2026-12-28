-- Authorize before expanding any roster. The digest, original task
-- input, results, source material and reviewer notes never leave this view.
authorized AS MATERIALIZED (
    SELECT r.*,c.seat_id,c.created_by owner_id,c.outcome,c.due_at,
           owner.name owner_name,manager.name manager_name,
           owner.enabled AND (owner.kind='admin' OR EXISTS (
             SELECT 1 FROM memberships m WHERE m.principal_id=c.created_by
               AND m.team_id=r.team_id AND m.role IN ('owner','reviewer'))) owner_active
    FROM readable_rounds r JOIN commitments c ON c.id=r.commitment_id
    JOIN principals owner ON owner.id=c.created_by
    JOIN seats manager ON manager.id=c.seat_id
    WHERE ($2 OR EXISTS (SELECT 1 FROM memberships m WHERE m.team_id=r.team_id
        AND m.principal_id=$1 AND m.role IN ('owner','reviewer')))
      AND ($3::uuid IS NULL OR r.id=$3)
      AND (NOT $4::boolean OR c.created_by=$1)
      AND ($5::uuid[] IS NULL OR r.commitment_id=ANY($5))
),
