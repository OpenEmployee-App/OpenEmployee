), needles AS MATERIALIZED (
    -- Probe the sorted vector for short queries instead of expanding every
    -- word of every passage. Quote each already-normalized lexeme as data.
    SELECT term,array_to_tsvector(ARRAY[term])::text::tsquery AS needle
    FROM terms,unnest(terms.features) AS f(term)
    WHERE cardinality(terms.features)<=16
), occurrences AS MATERIALIZED (
    SELECT v.citation_id,v.object_id,f.term
    FROM visible v JOIN needles f ON v.lexemes @@ f.needle
    UNION ALL
    SELECT v.citation_id, v.object_id, term
    FROM visible v CROSS JOIN terms
    CROSS JOIN LATERAL unnest(tsvector_to_array(v.lexemes)) AS f(term)
    WHERE cardinality(terms.features)>16 AND term=ANY(terms.features)
), frequencies AS (
    SELECT term, count(DISTINCT object_id) AS documents FROM occurrences GROUP BY term
), relevance AS (
    SELECT citation_id,sum(1.0/ln(1.0+documents)) AS coverage,count(*) AS matched
    FROM occurrences JOIN frequencies USING(term) GROUP BY citation_id
