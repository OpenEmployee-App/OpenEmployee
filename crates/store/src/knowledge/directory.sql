WITH visible AS (
    SELECT p.id, p.kind, p.identity_revision, coalesce(s.name,p.name) AS name,
           CASE WHEN p.kind = 'agent' THEN r.pack->>'title' ELSE common.label END AS context
    FROM principals p
    LEFT JOIN seats s ON s.principal_id=p.id
    LEFT JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
    LEFT JOIN LATERAL (
        SELECT t.label FROM memberships m JOIN teams t ON t.id=m.team_id
        WHERE m.principal_id=p.id AND ($2 OR EXISTS (
            SELECT FROM memberships mine WHERE mine.team_id=m.team_id AND mine.principal_id=$1))
        ORDER BY t.label,t.id LIMIT 1
    ) common ON true
    WHERE p.enabled AND p.id<>$1 AND ($6::uuid IS NULL OR p.id=$6)
      AND ($2 OR (p.kind='employee' AND common.label IS NOT NULL)
           OR (p.kind='agent' AND (s.public_profile OR EXISTS (
                SELECT FROM memberships mine WHERE mine.team_id=s.team_id AND mine.principal_id=$1))))
), members AS (
    SELECT principal_id,can_publish,can_delegate,expires_at
    FROM knowledge_members WHERE collection_id=$3 AND principal_id<>$1
), people AS (
    -- An existing grant remains revocable even if its person is no longer
    -- visible. The grant does not grant access to a hidden directory profile.
    SELECT coalesce(v.id,m.principal_id) AS principal_id,v.kind,v.name,v.context,v.identity_revision,
           m.principal_id IS NOT NULL AS member,
           coalesce(m.can_publish,false) AS can_publish,
           coalesce(m.can_delegate,false) AS can_delegate,m.expires_at
    FROM visible v FULL JOIN members m ON m.principal_id=v.id
    WHERE ($6::uuid IS NULL OR coalesce(v.id,m.principal_id)=$6)
      AND (($4::text IS NULL AND m.principal_id IS NOT NULL)
        OR ($4 IS NOT NULL AND v.id IS NOT NULL AND strpos(lower(v.name),lower($4))>0))
)
SELECT * FROM people
WHERE $5::uuid IS NULL OR (coalesce(lower(name),''),principal_id) > (
    SELECT coalesce(lower(name),''),principal_id FROM people WHERE principal_id=$5)
ORDER BY coalesce(lower(name),''),principal_id LIMIT 26
