-- Work with opaque IDs until the final top passages. Only visible
-- candidates participate in term frequencies and in ranking.
WITH literal AS MATERIALIZED (
    -- An unreadable or out-of-scope ID must not change the lexical fallback.
    SELECT citation_id FROM readable_passages
    WHERE principal_id=$1 AND lower(external_id)=lower($2)
      AND ($3::uuid IS NULL OR collection_id=$3)
      AND ($5::uuid[] IS NULL OR collection_id=ANY($5))
), terms AS MATERIALIZED (
    -- A literal hit still admits cross-references that contain every ID
    -- token. A shared prefix alone should not rank the entire collection.
    SELECT features,CASE WHEN EXISTS(SELECT FROM literal) THEN plainto_tsquery('simple',$2)
        ELSE knowledge_disjunction(features) END match_terms
    FROM (SELECT knowledge_query_terms($2) features) t
), exact_graph AS MATERIALIZED (
    -- Direct matches have weight 4 or 5. Follow an edge only from a
    -- unique visible record, not a unique citation: two namesakes may
    -- share one roster line. Text and literal matches remain independent.
    SELECT g.* FROM organization_candidates($1,$6,$3,$5) g
    WHERE g.weight>=4 OR NOT EXISTS (
        SELECT FROM visible_knowledge_entities e
        WHERE e.principal_id=$1 AND e.lookup_terms @> ARRAY[$6::text]
          AND ($3::uuid IS NULL OR e.collection_id=$3)
          AND ($5::uuid[] IS NULL OR e.collection_id=ANY($5))
        OFFSET 1
    )
), phrases AS MATERIALIZED (
    -- Match complete glossary entries inside a question. Keep internal
    -- punctuation (including hyphens in IDs); strip only surrounding prose.
    SELECT ARRAY(
        SELECT DISTINCT phrase FROM (
            SELECT btrim(array_to_string(words[i:i+n-1],' '),
                U&'.,;:!?"''()[]{}\00ab\00bb\00bf\2018\2019\201c\201d\300c\300d\3002\ff1f') phrase
            FROM (SELECT string_to_array($6,' ') AS words) q,
                 generate_subscripts(words,1) i, generate_series(1,5) n
            WHERE i+n-1<=cardinality(words)
        ) p WHERE length(phrase)>=2 AND phrase<>$6
    ) AS names
    WHERE NOT EXISTS(SELECT FROM literal) AND NOT EXISTS(SELECT FROM exact_graph)
), related AS MATERIALIZED (
    SELECT * FROM exact_graph
    UNION ALL
    -- A mention can contribute its own definition, never a relationship
    -- or a new query sent to another source. Keep ambiguous senses separate.
    (SELECT DISTINCT e.citation_id,1 FROM visible_knowledge_entities e
     WHERE cardinality((SELECT names FROM phrases))>0
       AND e.principal_id=$1 AND e.kind='term' AND e.verified
       AND ($3::uuid IS NULL OR e.collection_id=$3)
       AND ($5::uuid[] IS NULL OR e.collection_id=ANY($5))
       AND e.lookup_terms && (SELECT names FROM phrases)
     ORDER BY e.citation_id LIMIT 50)
), member_window AS MATERIALIZED (
    -- A missing ID can fall back to a term shared by the entire company.
    -- Walk the reader's collection indexes first (keep the lateral probes
    -- local with OFFSET 0), stopping on overflow. This is a superset only:
    -- permitted below still checks the entire source ACL.
    SELECT p.id,p.lexemes
    FROM knowledge_members m
    CROSS JOIN LATERAL (
        SELECT o.id,o.revision FROM knowledge_objects o
        WHERE o.collection_id=m.collection_id AND NOT o.removed OFFSET 0
    ) o
    CROSS JOIN LATERAL (
        SELECT p.id,p.lexemes FROM knowledge_passages p
        WHERE p.object_id=o.id AND p.revision=o.revision OFFSET 0
    ) p
    WHERE m.principal_id=$1 AND ($3::uuid IS NULL OR m.collection_id=$3)
      AND ($5::uuid[] IS NULL OR m.collection_id=ANY($5))
      AND (m.expires_at IS NULL OR m.expires_at>statement_timestamp())
    LIMIT 2049
), sampled_text AS (
    -- PostgreSQL fills member_window on demand. Keep the initial probe
    -- at 257 rows for rare terms; a visible literal skips it altogether.
    SELECT p.id FROM member_window p,terms
    WHERE NOT EXISTS(SELECT FROM literal) AND NOT EXISTS(SELECT FROM member_window OFFSET 256)
      AND p.lexemes @@ terms.match_terms
    UNION ALL
    SELECT p.id FROM knowledge_passages p,terms
    WHERE (EXISTS(SELECT FROM literal) OR EXISTS(SELECT FROM member_window OFFSET 256))
      AND p.lexemes @@ terms.match_terms
), matching_titles AS NOT MATERIALIZED (
    SELECT p.id FROM knowledge_revisions r JOIN knowledge_passages p USING(object_id,revision)
        WHERE lower(r.title)=lower($2)
), candidate_window AS MATERIALIZED (
    -- A generic plan can scan every passage to resolve a handful of IDs.
    -- Stop sampling at the first overflow. This is never a result cutoff.
    SELECT ARRAY(
        SELECT id FROM sampled_text UNION ALL SELECT citation_id FROM literal
        UNION ALL SELECT id FROM matching_titles UNION ALL SELECT citation FROM related
        LIMIT 257
    ) AS ids
), matching_text AS (
    -- Only a candidate overflow needs the full set. Check whether the
    -- reader's scope fits in a larger probe before expanding a broad
    -- company-wide posting list. Never rank a truncated reader window.
    SELECT p.id FROM member_window p,terms
    WHERE NOT EXISTS(SELECT FROM member_window OFFSET 2048) AND p.lexemes @@ terms.match_terms
    UNION ALL
    SELECT p.id FROM knowledge_passages p,terms
    WHERE EXISTS(SELECT FROM member_window OFFSET 2048) AND p.lexemes @@ terms.match_terms
), candidates AS (
    SELECT id FROM matching_text UNION SELECT citation_id FROM literal
    UNION SELECT id FROM matching_titles UNION SELECT citation FROM related
), permitted AS NOT MATERIALIZED (
    SELECT citation_id,object_id,ordinal,observed_at,lexemes,external_id,title
    FROM readable_passages WHERE principal_id=$1 AND ($3::uuid IS NULL OR collection_id=$3)
      AND ($5::uuid[] IS NULL OR collection_id=ANY($5))
), visible AS MATERIALIZED (
    SELECT v.citation_id, v.object_id, v.ordinal, v.observed_at, v.lexemes,
        lower(v.external_id)=lower($2) AS exact_id, lower(v.title)=lower($2) AS exact_title,
        coalesce(g.weight,0) AS graph_weight
    FROM (
        -- ANY ignores duplicates across channels. Larger sets instead use
        -- the complete deduplicated join, with the same visibility checks.
        SELECT p.* FROM permitted p WHERE p.citation_id=ANY(
            (SELECT ids FROM candidate_window WHERE cardinality(ids)<=256)::uuid[])
        UNION ALL
        SELECT p.* FROM permitted p JOIN candidates d ON d.id=p.citation_id
        WHERE (SELECT cardinality(ids)>256 FROM candidate_window)
    ) v LEFT JOIN related g ON g.citation=v.citation_id
