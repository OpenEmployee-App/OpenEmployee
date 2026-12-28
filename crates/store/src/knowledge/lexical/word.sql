), relevance AS (
    -- A single word gives every matching passage the same positive
    -- weight. Title, ID and graph hits can still miss the word.
    SELECT citation_id,1 AS coverage,1 AS matched
    FROM visible CROSS JOIN terms WHERE lexemes @@ terms.match_terms
