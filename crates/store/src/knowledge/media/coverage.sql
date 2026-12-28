SELECT origin.sample_id AS citation_id, jsonb_agg(sample.locator) AS locators,
       CASE WHEN count(sample.source_truncated) = count(*)
                 AND bool_and(sample.source_truncated) = bool_or(sample.source_truncated)
            THEN bool_or(sample.source_truncated) END AS truncated
FROM readable_passages root
JOIN knowledge_rankable_media origin ON origin.citation_id = root.citation_id
JOIN readable_passages visible ON visible.principal_id = root.principal_id
    AND visible.collection_id = root.collection_id AND visible.object_id = root.object_id
    AND visible.revision = root.revision AND visible.binding = root.binding
    AND visible.generation = root.generation
JOIN knowledge_rankable_media sample ON sample.citation_id = visible.citation_id
    AND sample.config_id = origin.config_id AND sample.source_sha256 = origin.source_sha256
WHERE root.principal_id = $1 AND origin.sample_id = ANY($2)
    AND origin.locator->>'kind' IN ('audio','video')
GROUP BY origin.sample_id
HAVING count(*) BETWEEN 1 AND 20
