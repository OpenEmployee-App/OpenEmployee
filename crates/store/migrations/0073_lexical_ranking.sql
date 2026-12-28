-- PostgreSQL's simple parser treats an entire unspaced sentence as a
-- single word. Keep original lexemes for IDs and add overlapping pairs
-- within Han, kana and Hangul runs only. Never join across fields.
CREATE FUNCTION knowledge_pairs(body text) RETURNS text[]
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT coalesce(array_agg(DISTINCT token),ARRAY[]::text[])
    FROM (
        SELECT substring(run[1] FROM n FOR 2) AS token
        FROM regexp_matches(body, U&'[\3400-\4dbf\4e00-\9fff\3041-\309f\30a1-\30ff\ac00-\d7a3]+','g') run
        CROSS JOIN LATERAL generate_series(1,length(run[1])-1) n
    ) pairs
$$;
CREATE FUNCTION knowledge_terms(original tsvector, title text, location text, body text)
RETURNS tsvector LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT original || array_to_tsvector(knowledge_pairs(title) || knowledge_pairs(location) || knowledge_pairs(body))
$$;

-- Rebuild only CJK documents on upgrades. Other installations keep their
-- original postings, and indexing uses the same function for new records.
UPDATE knowledge_passages p SET lexemes=knowledge_terms(p.lexemes,r.title,p.locator,p.content)
FROM knowledge_revisions r WHERE r.object_id=p.object_id AND r.revision=p.revision
AND (p.content || r.title || p.locator) ~ U&'[\3400-\4dbf\4e00-\9fff\3041-\309f\30a1-\30ff\ac00-\d7a3]';

-- Do not let an English question's common words generate most of the
-- candidate set. Preserve single word queries and exact title/ID lookup.
CREATE FUNCTION knowledge_query_terms(query_text text) RETURNS text[]
LANGUAGE sql STABLE STRICT PARALLEL SAFE AS $$
    WITH tokens AS (
        SELECT tsvector_to_array(to_tsvector('simple',query_text)) || knowledge_pairs(query_text) AS raw
    )
    SELECT coalesce((
        SELECT array_agg(DISTINCT token) FROM unnest(raw) token
        WHERE token !~ '^[a-z]+$' OR cardinality(ts_lexize('english_stem',token))>0
    ),raw) FROM tokens
$$;
CREATE FUNCTION knowledge_disjunction(tokens text[]) RETURNS tsquery
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT string_agg(quote_literal(word),' | ')::tsquery
    FROM unnest(tokens) word
$$;
CREATE INDEX knowledge_title_lookup ON knowledge_revisions (lower(title));
