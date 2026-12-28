SELECT d.id, d.name, d.control_revision AS destination_control,
       a.control_revision AS source_control, a.principal_id AS worker,
       d.principal_id AS replacement, a.primary_model AS model, ra.policy
FROM seats a JOIN seats d ON d.team_id=a.team_id AND d.id<>a.id
JOIN seat_research ra ON ra.seat_id=a.id AND ra.role_digest=a.role_digest
JOIN seat_research rd ON rd.seat_id=d.id AND rd.role_digest=d.role_digest
JOIN principals old ON old.id=a.principal_id AND old.enabled
JOIN principals fresh ON fresh.id=d.principal_id AND fresh.enabled
JOIN principals r ON r.id=$2 AND r.enabled AND r.kind IN ('admin','employee')
JOIN seat_spend budget ON budget.seat_id=d.id
JOIN model_profiles profile ON profile.id=a.primary_model AND profile.enabled
WHERE a.id=$1 AND ($3::uuid IS NULL OR d.id=$3)
 AND strpos(lower(d.name),lower($4))>0
 AND d.role=a.role AND d.role_digest=a.role_digest
 AND d.mode=a.mode AND a.mode IN ('supervised','autonomous')
 AND NOT (d.paused OR d.release_pending OR a.paused OR a.release_pending)
 AND ra.policy<>'null'::jsonb AND rd.policy=ra.policy
 AND d.primary_model=a.primary_model AND d.fallback_model IS NOT DISTINCT FROM a.fallback_model
 AND (r.kind='admin' OR ((a.company_requests OR seat_request_granted(a.id,r.id))
    AND (d.company_requests OR seat_request_granted(d.id,r.id))))
 AND NOT EXISTS(SELECT 1 FROM tasks WHERE seat_id=d.id AND state NOT IN ('done','closed','canceled'))
 AND NOT EXISTS(SELECT 1 FROM leases WHERE seat_id=d.id)
 AND NOT EXISTS(SELECT 1 FROM github_pull_watches w JOIN github_pull_reviews j ON j.watch_id=w.id
      WHERE w.seat_id=d.id AND j.lease IS NOT NULL AND j.lease_until>clock_timestamp())
ORDER BY lower(d.name),d.id LIMIT 26
