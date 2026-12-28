-- t is the authorized task row. Reuse the same comparison for lists, lanes
-- and details. Employee instructions and answers stay in request history.
CASE WHEN t.state='waiting' THEN (
    SELECT jsonb_build_object(
        'name',person.name, 'state',c.state,
        'expires_at',CASE WHEN c.state<>'completed' THEN c.expires_at END,
        'pending',count(*) FILTER (WHERE c.state<>'completed') OVER (),
        'replies',count(*) FILTER (WHERE c.state='completed') OVER ()
    )
    FROM chat_cards c JOIN seats s ON s.id=c.seat_id
    JOIN principals worker ON worker.id=s.principal_id AND worker.enabled
    JOIN principals person ON person.id=c.employee_id AND person.enabled AND person.kind IN ('admin','employee')
    JOIN principals issuer ON issuer.id=c.issued_by AND issuer.enabled
    JOIN chat_card_settings g ON g.connection_id=c.connection_id AND g.revision=c.settings_revision
    JOIN connections k ON k.id=c.connection_id AND k.enabled AND (k.team_id IS NULL OR k.team_id=s.team_id)
    JOIN chat_actor_directory a ON a.connection_id=k.id AND a.provider=k.provider
        AND a.employee_id=c.employee_id AND a.external_actor=c.external_actor
    WHERE c.task_id=t.id AND c.seat_id=t.seat_id AND c.revision=t.revision
      AND c.proposal_id IS NULL AND c.policy_revision=s.policy_revision AND NOT s.paused
      AND ((c.state IN ('offered','accepted') AND c.expires_at>statement_timestamp())
           OR (c.state='completed' AND c.evidence IS NOT NULL))
      AND ($2='admin' OR EXISTS (SELECT FROM memberships m WHERE m.team_id=s.team_id
          AND m.principal_id=$1 AND m.role IN ('owner','reviewer')))
      AND (issuer.kind='admin' OR (issuer.kind='employee' AND EXISTS (
          SELECT FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=issuer.id
              AND m.role IN ('owner','reviewer'))))
      AND task_knowledge_readable(t.id,$1) AND task_knowledge_current(t.id)
      AND task_knowledge_readable(t.id,c.employee_id)
    ORDER BY (c.state='completed'),CASE WHEN c.state<>'completed' THEN c.expires_at END,
        c.created_at DESC,c.id DESC LIMIT 1
) END
