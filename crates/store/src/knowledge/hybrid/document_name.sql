-- Preserve the lexical channel's exact, verified document match through
-- fusion and reranking. Count records, not citations: two namesakes can
-- cite the same passage. A directory label never overrides a source ID.
WITH names AS MATERIALIZED (
    SELECT kind,verified,citation_id FROM visible_knowledge_entities
    WHERE principal_id=$1 AND collection_id=$2 AND lookup_terms @> ARRAY[$3::text]
    LIMIT 2
), document_match AS (
    SELECT CASE WHEN p.precedence->>'status'='superseded'
             THEN (p.precedence->>'peer')::uuid ELSE p.citation_id END AS id
    FROM names n JOIN readable_passages p USING(citation_id)
    WHERE p.principal_id=$1 AND p.collection_id=$2 AND p.origin='published'
      AND n.verified AND n.kind='document' AND (SELECT count(*) FROM names)=1
      AND NOT EXISTS (SELECT FROM readable_passages r
           WHERE r.principal_id=$1 AND r.collection_id=$2 AND r.object_id<>p.object_id
             AND lower(r.title)=lower($4))
      AND NOT EXISTS (SELECT FROM readable_passages r
           WHERE r.principal_id=$1 AND r.collection_id=$2 AND lower(r.external_id)=lower($4))
)
