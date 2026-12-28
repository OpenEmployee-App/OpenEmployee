-- The immutable Teams tenant comes from the administrator's existing
-- registration. Ingress alone is insufficient: require a separate exact
-- channel grant and the unmodified Graph preset, with no stored credential.
SELECT s.id AS seat_id,s.name,s.control_revision,s.principal_id,s.role_digest,s.team_id,
       owner.id AS owner_id,owner.identity_revision AS owner_revision,a.stream_epoch,
       i.tenant AS tenant_id,b.id AS binding_id,g.id AS grant_id,g.grant_spec AS grant,
       coalesce(policy.rules->'require_review' ? b.capability,false) AS policy_review
FROM seats s
JOIN principals p ON p.id=s.principal_id AND p.enabled AND p.kind='agent'
JOIN principals owner ON owner.id=$3 AND owner.enabled AND owner.kind='admin'
JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
JOIN grants g ON g.seat_id=s.id AND g.revoked_at IS NULL
JOIN eligible_bindings b ON b.id=g.binding_id AND b.enabled AND b.team_id=s.team_id
JOIN connections c ON c.id=b.connection_id AND c.enabled AND c.provider='teams'
    AND c.endpoint=$5 AND c.secret IS NULL AND c.team_id=s.team_id
JOIN teams_ingress i ON i.connection_id=c.id
JOIN operations o ON o.connection_id=c.id AND o.capability=b.capability AND o.definition=$7
JOIN oe_audit_retention a ON a.singleton AND NOT a.review_required
LEFT JOIN (SELECT rules FROM company_control_versions ORDER BY revision DESC LIMIT 1) policy ON true
WHERE s.id=$1 AND NOT s.paused AND NOT s.release_pending AND s.mode<>'replay'
  AND NOT EXISTS(SELECT FROM teams_ingress bot WHERE bot.tenant=i.tenant AND bot.bot_app_id=$4)
  AND b.id=$2 AND b.capability=$6 AND g.grant_spec=b.grant_spec
  AND g.grant_spec->>'connection'=c.id::text AND g.grant_spec->>'capability'=b.capability
  AND (g.grant_spec->>'expires_at' IS NULL OR (g.grant_spec->>'expires_at')::timestamptz>clock_timestamp())
  AND r.pack->'capabilities' ? b.capability
  AND NOT coalesce(policy.rules->'deny_capabilities' ? b.capability,false)
FOR SHARE OF p,owner,r,g,b,c,i,o,a
