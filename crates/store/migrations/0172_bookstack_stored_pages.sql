-- Older BookStack reads could include rendered pages from a different book.
-- Retire those proofs and restart the traversal, including partial scans.
WITH held AS (
    UPDATE knowledge_collections c
       SET generation = generation + 1, refresh_required = true
      FROM connections k
     WHERE c.connection_id = k.id AND k.provider = 'bookstack'
       AND c.origin = 'synchronized'
    RETURNING c.id
)
UPDATE knowledge_sync q
   SET scan_id = gen_random_uuid(), cursor_secret = NULL, pages = 0,
       lease_id = NULL, lease_until = NULL,
       failed_at = NULL, failed_object_id = NULL,
       state = CASE WHEN failures > 0 OR state IN ('restricted','throttled')
                    THEN state ELSE 'pending' END,
       due_at = CASE WHEN failures > 0 OR state IN ('restricted','throttled')
                     THEN due_at ELSE clock_timestamp() END
  FROM held WHERE q.collection_id = held.id;

DELETE FROM knowledge_object_rights g
 USING knowledge_objects o, knowledge_collections c, connections k
 WHERE g.object_id = o.id AND o.collection_id = c.id
   AND c.origin = 'synchronized' AND c.connection_id = k.id
   AND k.provider = 'bookstack';
