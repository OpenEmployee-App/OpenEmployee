-- Management inventory: no destination, entry URL, session ID or cookie.
WITH page AS MATERIALIZED (
    SELECT id,label,authority,max_seconds,daily_viewer_seconds
    FROM preview_services WHERE seat_id=$1 AND enabled AND ($2::uuid IS NULL OR id>$2)
    ORDER BY id LIMIT 11
), today AS (SELECT (statement_timestamp() AT TIME ZONE 'UTC')::date AS day),
shared_names AS MATERIALIZED (
    SELECT lower(trim(name)) AS label FROM principals WHERE kind IN ('admin','employee')
    GROUP BY 1 HAVING count(*)>1
)
SELECT jsonb_build_object(
    'id',p.id,'label',p.label,'hostname',p.authority,'max_seconds',p.max_seconds,
    'daily_viewer_seconds',p.daily_viewer_seconds,'day',today.day,
    'remaining_seconds',CASE WHEN p.daily_viewer_seconds IS NOT NULL
        THEN greatest(0,p.daily_viewer_seconds::bigint*1000000-coalesce(d.reserved_micros,0))/1000000 END,
    'tomorrow_reserved_seconds',CASE WHEN p.daily_viewer_seconds IS NOT NULL
        THEN (coalesce(n.reserved_micros,0)+999999)/1000000 END,
    'viewers',ARRAY(
        SELECT jsonb_build_object('id',h.id,'name',h.name,'enabled',h.enabled,
            'shared_name',names.label IS NOT NULL,
            'reserved',EXISTS(SELECT FROM preview_sessions s
                JOIN current_preview_sessions a ON a.id=s.id
                WHERE s.service_id=p.id AND s.actor_id=h.id AND s.revoked_at IS NULL))
        FROM preview_viewers v JOIN principals h ON h.id=v.actor_id
        LEFT JOIN shared_names names ON names.label=lower(trim(h.name))
        WHERE v.service_id=p.id ORDER BY h.name,h.id
    )
) FROM page p CROSS JOIN today
LEFT JOIN preview_visit_days d ON d.service_id=p.id AND d.day=today.day
LEFT JOIN preview_visit_days n ON n.service_id=p.id AND n.day=today.day+1
ORDER BY p.id
