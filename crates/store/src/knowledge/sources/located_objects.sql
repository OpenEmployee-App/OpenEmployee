-- Notion rows and TestRail cases have one upstream identity but several
-- independently citable fields. Match terms across fields without
-- indexing a second, countable copy of the object. The caller supplies
-- only collections in scope. The resulting IDs still require a live read.
located_objects AS (
    SELECT o.id
    FROM requested q
    JOIN knowledge_collections c ON c.id=q.id AND c.origin='synchronized'
    JOIN connections k ON k.id=c.connection_id AND k.provider IN ('notion','testrail') AND k.enabled
    JOIN knowledge_objects o ON o.collection_id=c.id AND NOT o.removed
    JOIN knowledge_passages p ON p.object_id=o.id AND p.revision=o.revision
    CROSS JOIN LATERAL unnest(tsvector_to_array(p.lexemes)) AS f(term)
    WHERE NOT c.paused AND NOT c.refresh_required AND cardinality(q.words)>1
      AND p.lexemes @@ knowledge_disjunction(q.words)
      AND f.term=ANY(q.words)
    GROUP BY o.id,q.words
    HAVING count(DISTINCT f.term)=cardinality(q.words)
)
