-- A service binding can survive its last share so the owner can remove it.
-- Count a selected scope only when the same current share is usable.
WITH scopes AS (
    SELECT m.principal_id,c.paused,c.refresh_required,
           (r.policy->'collections') ? c.id::text AS selected
    FROM knowledge_members m
    JOIN knowledge_collections c ON c.id=m.collection_id
    JOIN seats w ON w.principal_id=m.principal_id
    LEFT JOIN seat_research r ON r.seat_id=w.id AND r.role_digest=w.role_digest
    WHERE c.connection_id=$1 AND c.origin='synchronized'
        AND (m.expires_at IS NULL OR m.expires_at>statement_timestamp())
), summaries AS (
    SELECT principal_id,bool_or(NOT paused) AS shared,
           CASE WHEN bool_or(selected AND NOT paused AND NOT refresh_required) THEN 'selected'
                WHEN bool_or(selected AND NOT paused) THEN 'refresh_required'
                WHEN bool_or(selected) OR bool_and(paused) THEN 'paused'
                ELSE 'not_selected' END AS scope
    FROM scopes GROUP BY principal_id
)
SELECT jsonb_build_object(
    'worker',w.name,'principal_id',w.principal_id,'identity',i.id,'expires_at',i.expires_at,
    'purpose','worker_research','scope',coalesce(s.scope,'unshared'),
    'account_state',CASE WHEN i.id IS NULL THEN 'disconnected'
                         WHEN i.expires_at<=statement_timestamp() THEN 'expired'
                         ELSE 'configured' END)
FROM seats w JOIN principals p ON p.id=w.principal_id AND p.enabled
LEFT JOIN knowledge_identities i ON i.principal_id=w.principal_id
    AND i.connection_id=$1 AND i.revoked_at IS NULL
LEFT JOIN summaries s ON s.principal_id=w.principal_id
WHERE i.id IS NOT NULL OR s.shared
ORDER BY w.name,w.principal_id LIMIT 1000
