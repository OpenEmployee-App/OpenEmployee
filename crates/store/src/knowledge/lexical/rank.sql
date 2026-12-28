), redirects AS MATERIALIZED (
    -- A match in an amended section spends a slot in the document
    -- that will be shown. Probe only potential pairs; the reader's
    -- current, reciprocal marker decides whether the redirect applies.
    SELECT d.alternative AS citation_id,g.object_id
    FROM visible v JOIN knowledge_precedence d ON d.alternative=v.citation_id
    JOIN readable_passages g ON g.principal_id=$1 AND g.citation_id=d.governing
    WHERE NOT v.exact_id AND d.ended_at IS NULL AND g.object_id<>v.object_id
      AND (g.precedence->>'peer')::uuid=v.citation_id
), winners AS (
    SELECT v.citation_id,exact_id,exact_title,graph_weight,observed_at,v.object_id,ordinal,
        coalesce(d.object_id,v.object_id) AS shown,
        coalesce(r.coverage,0) AS coverage,coalesce(r.matched,0) AS matched,
        coalesce(ts_rank_cd(v.lexemes,t.match_terms,32),0) AS proximity
    FROM visible v LEFT JOIN relevance r USING(citation_id)
    LEFT JOIN redirects d USING(citation_id) CROSS JOIN terms t
), ranked AS (
    SELECT *, row_number() OVER (PARTITION BY shown ORDER BY exact_id DESC,exact_title DESC,
        graph_weight DESC,coverage DESC,matched DESC,proximity DESC,observed_at DESC,object_id,ordinal)
        AS pos FROM winners
), shortlist AS MATERIALIZED (
    -- One owner decision can occupy both leading sections of a manual.
    -- Its members are disjoint pairs, so a third match always supplies
    -- an independent section. Check for duplicate pairs in this window.
    SELECT citation_id,shown,exact_id,pos,
        row_number() OVER (ORDER BY exact_id DESC,exact_title DESC,graph_weight DESC,
        least(pos,2),coverage DESC,matched DESC,proximity DESC,observed_at DESC,object_id,ordinal) AS priority
    FROM ranked WHERE pos<=3 ORDER BY priority LIMIT (3*$4)
), paired AS (
    SELECT b.shown FROM shortlist a JOIN shortlist b USING(shown)
    JOIN readable_passages p ON p.principal_id=$1 AND p.citation_id=b.citation_id
    WHERE a.pos=1 AND b.pos=2 AND NOT b.exact_id
      AND (p.precedence->>'peer')::uuid=a.citation_id
), top_hits AS (
    SELECT s.citation_id,s.priority FROM shortlist s LEFT JOIN paired p USING(shown)
    WHERE s.pos=1 OR s.pos=CASE WHEN p.shown IS NULL THEN 2 ELSE 3 END
    ORDER BY s.priority LIMIT $4
)
SELECT v.*, v.content AS excerpt FROM top_hits h JOIN readable_passages v USING(citation_id)
WHERE v.principal_id=$1 ORDER BY h.priority
