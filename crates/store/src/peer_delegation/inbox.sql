WITH directory AS NOT MATERIALIZED (
    SELECT s.id,
           (h.kind='admin' OR m.role IS NOT DISTINCT FROM 'owner') AS owns,
           CASE WHEN h.kind='admin' OR (w.enabled AND (s.public_profile OR m.role IS NOT NULL))
             THEN jsonb_build_object('name',s.name,'team',t.label,'role',r.pack->>'title') END AS label
    FROM seats s JOIN teams t ON t.id=s.team_id
    JOIN principals w ON w.id=s.principal_id
    JOIN principals h ON h.id=$1 AND h.enabled
    JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
    LEFT JOIN memberships m ON m.team_id=s.team_id AND m.principal_id=h.id
), visible AS (
    SELECT d.id,d.created_at,d.expires_at,d.offer->>'title' AS title,
           CASE WHEN d.verified_at IS NOT NULL THEN 'reviewed'
                WHEN d.revoked_at IS NOT NULL THEN 'revoked'
                WHEN d.expires_at<=clock_timestamp() THEN 'expired'
                WHEN d.child_id IS NOT NULL THEN 'assigned'
                WHEN d.accepted_at IS NOT NULL THEN 'accepted'
                ELSE 'offered' END AS status,
           s.label AS sender,r.label AS receiver,
           (r.owns AND d.source_owner<>$1) AS incoming,
           CASE WHEN d.offer->>'capability'='tracker.issue.read' THEN 'read' ELSE 'rename' END AS action
    FROM peer_delegations d JOIN directory s ON s.id=d.source_seat
    JOIN directory r ON r.id=d.destination
    WHERE s.owns OR r.owns
), matches AS (
    SELECT * FROM visible WHERE strpos(lower(concat_ws(' ',title,
        sender->>'name',sender->>'team',receiver->>'name',receiver->>'team')),lower($2))>0
), filtered AS (
    SELECT * FROM matches WHERE $3='all' OR ($3='incoming' AND incoming)
        OR ($3='outgoing' AND NOT incoming) OR ($3='review' AND incoming AND status='offered')
), page AS (
    SELECT * FROM filtered WHERE $4::uuid IS NULL OR (created_at,id) <
        (SELECT created_at,id FROM filtered WHERE id=$4)
    ORDER BY created_at DESC,id DESC LIMIT 26
)
SELECT jsonb_build_object(
    'items',coalesce((SELECT jsonb_agg(to_jsonb(p) ORDER BY created_at DESC,id DESC)
        FROM (SELECT * FROM page ORDER BY created_at DESC,id DESC LIMIT 25) p),'[]'::jsonb),
    'next',CASE WHEN (SELECT count(*) FROM page)>25 THEN
        (SELECT id FROM page ORDER BY created_at DESC,id DESC OFFSET 24 LIMIT 1) END,
    'counts',(SELECT jsonb_build_object('all',count(*),'review',count(*) FILTER (WHERE incoming AND status='offered'),
        'incoming',count(*) FILTER (WHERE incoming),'outgoing',count(*) FILTER (WHERE NOT incoming)) FROM matches)
)
