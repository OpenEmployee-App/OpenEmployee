-- Use current local procedures only. Never imply that a partial packet
-- or just one side of a governing pair is the entire published rule.
SELECT o.id,o.revision
FROM knowledge_revisions r
JOIN knowledge_objects o ON o.id=r.object_id AND o.revision=r.revision
WHERE o.collection_id=$1 AND NOT o.removed AND r.authority='procedure'
  AND r.observed_at BETWEEN statement_timestamp()-make_interval(mins=>$2) AND statement_timestamp()
  AND NOT EXISTS (SELECT FROM discovered_work d
      WHERE d.seat_id=$3 AND d.procedure_id=o.id AND d.procedure_revision=o.revision)
  AND NOT EXISTS (SELECT FROM tasks t WHERE t.seat_id=$3 AND t.state NOT IN ('done','closed','canceled'))
  AND (SELECT count(*) BETWEEN 1 AND 6 AND bool_and(p.precedence IS NULL)
          AND sum(octet_length(p.content)+octet_length(p.title)+octet_length(p.locator)) <= 12000
       FROM (
           SELECT content,title,locator,precedence FROM readable_passages
           WHERE principal_id=$4 AND collection_id=$1 AND object_id=o.id AND revision=o.revision
           LIMIT 7
       ) p)
ORDER BY r.observed_at,o.id LIMIT 1 FOR SHARE OF o SKIP LOCKED
