WITH queries AS MATERIALIZED (
    SELECT ARRAY(SELECT value::real FROM jsonb_array_elements_text(q.data)) AS vector
    FROM jsonb_array_elements($5::jsonb) AS q(data)
), eligible AS MATERIALIZED (
    SELECT s.sample_id,s.embedding,p.object_id,
           ($4::text<>'' AND lower($4) IN (lower(p.external_id),lower(p.title))) AS exact,
           CASE WHEN $4='' THEN 0 ELSE ts_rank_cd(p.lexemes || to_tsvector('simple',coalesce(s.description,'')) ||
              jsonb_to_tsvector('simple',coalesce(s.transcript,'[]'::jsonb),'["string"]'),
              websearch_to_tsquery('simple',$4)) END AS lexical
    FROM knowledge_rankable_media s JOIN readable_passages p USING(citation_id)
    WHERE s.config_id=$1 AND p.principal_id=$2 AND p.collection_id=$3
      AND (p.origin='published' OR EXISTS (
          SELECT 1 FROM knowledge_object_rights g JOIN processing_reservations r ON r.id=$7
          WHERE g.object_id=p.object_id AND g.principal_id=p.principal_id
            AND g.revision=p.revision AND g.checked_at>=r.reserved_at
      ))
), similarities AS (
    SELECT e.sample_id,e.object_id,e.exact,e.lexical,
           (SELECT max((SELECT sum(a::double precision*b::double precision)
              FROM unnest(e.embedding,q.vector) AS pair(a,b))) FROM queries q) AS similarity
    FROM eligible e
), ranked AS (
    SELECT *,
        row_number() OVER (ORDER BY similarity DESC,sample_id) AS dense_rank,
        row_number() OVER (ORDER BY lexical DESC,similarity DESC,sample_id) AS lexical_rank
    FROM similarities
    WHERE exact OR lexical>0 OR similarity>0
), fused AS (
    SELECT *,1.0/(60+dense_rank) + CASE WHEN lexical>0 THEN 1.0/(60+lexical_rank) ELSE 0 END AS score
    FROM ranked
), diverse AS (
    SELECT *,row_number() OVER (PARTITION BY object_id ORDER BY score DESC,similarity DESC,sample_id) AS position
    FROM fused
)
SELECT d.sample_id,s.citation_id,d.similarity,s.locator,s.source_sha256,s.projection_sha256,s.description,s.transcript
FROM diverse d JOIN knowledge_rankable_media s USING(sample_id)
WHERE d.position<=2
ORDER BY d.exact DESC,d.score DESC,d.similarity DESC,d.sample_id LIMIT $6
