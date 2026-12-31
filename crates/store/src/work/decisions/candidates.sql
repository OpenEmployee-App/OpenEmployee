-- Resolve the actor, task and pending record before checking evidence.
-- Only carry lightweight keys through the sort and load the bounded page's
-- private proposal payloads for validation inside the store.
WITH scoped AS (
    SELECT t.id,t.seat_id,t.updated_at,s.team_id,s.mode,s.policy_revision,
           p.id AS proposal_id,d.id IS NOT NULL AS received,run.job_id IS NOT NULL AS stopped_computer,
           least(d.expires_at,(
               SELECT min(c.due_at) FROM commitment_tasks ct
               JOIN commitments c ON c.id=ct.commitment_id
               JOIN seats owner ON owner.id=c.seat_id AND owner.team_id=s.team_id
               WHERE ct.task_id=t.id AND c.state IN ('planned','communicated')
           )) AS due_at
    FROM tasks t
    JOIN seats s ON s.id=t.seat_id
    JOIN principals agent ON agent.id=s.principal_id AND agent.enabled AND agent.kind='agent'
    LEFT JOIN proposals p ON p.task_id=t.id AND p.state IN ('proposed','dispatching','uncertain')
    LEFT JOIN attempts a ON a.proposal_id=p.id
    LEFT JOIN task_outcomes o ON o.task_id=t.id AND o.revision=t.revision AND o.reviewed_by IS NULL
    LEFT JOIN peer_delegations d ON d.child_id=t.id
    LEFT JOIN stopped_computer_reviews run ON t.state='waiting'
        AND run.task_id=t.id AND run.seat_id=t.seat_id AND run.task_revision=t.revision
    WHERE t.state IN ('waiting_approval','needs_reconciliation','waiting')
      AND ($2 OR EXISTS (SELECT FROM memberships m WHERE m.team_id=s.team_id
               AND m.principal_id=$1 AND m.role IN ('owner','reviewer')))
      AND ($3::uuid IS NULL OR s.id=$3)
      AND ($10::uuid IS NULL OR t.id=$10)
      AND ($4::text IS NULL OR (CASE WHEN run.job_id IS NOT NULL THEN 'computer' ELSE t.state END)=$4)
      AND (d.id IS NULL OR (
          d.destination=s.id AND d.recipient_principal=s.principal_id
          AND t.parent_id=d.task_id AND t.requester_id=d.source_principal
          AND d.source_owner<>$1 AND d.verified_at IS NULL
          -- Ending an assignment cannot erase an earlier unresolved write.
          AND (t.state='needs_reconciliation' OR
               (d.revoked_at IS NULL AND d.expires_at>statement_timestamp()))
          AND (p.id IS NULL OR p.effect=d.acceptance->'effect')
      ))
      AND CASE t.state
        WHEN 'waiting_approval' THEN p.state='proposed' AND p.revision=t.revision
          AND p.policy_revision=s.policy_revision AND NOT s.paused AND NOT s.release_pending
          AND a.id IS NULL
          AND NOT EXISTS (SELECT FROM approvals x WHERE x.proposal_id=p.id
                           AND x.digest=p.digest AND x.expires_at>statement_timestamp())
          AND EXISTS (SELECT FROM role_versions r WHERE r.role=s.role AND r.digest=s.role_digest
                      AND r.pack->'capabilities' ? (p.effect->>'capability'))
        WHEN 'needs_reconciliation' THEN p.state='uncertain' AND a.outcome='uncertain'
          AND p.revision=t.revision AND a.seat_id=t.seat_id
          AND a.connection::text=p.effect#>>'{target,connection}' AND a.resource=p.effect#>>'{target,resource}'
          AND (s.mode='replay')=(SELECT id=$5 FROM company WHERE singleton)
        WHEN 'waiting' THEN p.id IS NULL AND CASE WHEN run.job_id IS NOT NULL THEN
            $2 OR EXISTS (SELECT FROM memberships m WHERE m.team_id=s.team_id
                          AND m.principal_id=$1 AND m.role='owner')
          ELSE o.proposed_by=s.principal_id
            AND cardinality(o.evidence) BETWEEN 1 AND 16 AND length(trim(o.report))>0 END
        ELSE false END
), batch AS MATERIALIZED (
    SELECT * FROM scoped
    WHERE $7::timestamptz IS NULL OR
      (coalesce(due_at,'infinity'),updated_at,id) >
      (coalesce($6::timestamptz,'infinity'),$7,$8::uuid)
    ORDER BY due_at NULLS LAST,updated_at,id LIMIT $9
)
SELECT t.id,t.seat_id,t.title,t.revision,t.state,t.created_at,t.updated_at,
       b.team_id,b.mode,b.policy_revision,b.received,b.due_at,b.stopped_computer,b.proposal_id,p.digest,p.effect,o.evidence,
       EXISTS (SELECT FROM task_knowledge_dependencies k WHERE k.task_id=t.id) AS has_dependencies,
       EXISTS (SELECT FROM proposals cal WHERE cal.task_id=t.id
         AND cal.effect->>'capability' IN ('calendar.event.responses','calendar.event.cancellation_status')) AS has_calendar,
       EXISTS (SELECT FROM development_delivery line WHERE line.task_id=t.id) AS has_delivery
FROM batch b JOIN tasks t ON t.id=b.id
LEFT JOIN proposals p ON p.id=b.proposal_id
LEFT JOIN task_outcomes o ON o.task_id=t.id AND t.state='waiting' AND o.revision=t.revision
    AND o.reviewed_by IS NULL
ORDER BY b.due_at NULLS LAST,t.updated_at,t.id
