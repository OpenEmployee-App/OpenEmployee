-- The graph contains claims, not grants. Both endpoints and the relationship
-- itself have independent, revision-bound sources.
CREATE TABLE knowledge_entities (
    id uuid PRIMARY KEY,
    collection_id uuid NOT NULL REFERENCES knowledge_collections(id),
    external_key text NOT NULL,
    kind text NOT NULL,
    name text NOT NULL,
    aliases jsonb NOT NULL,
    lookup_terms text[] NOT NULL,
    verified boolean NOT NULL,
    citation_id uuid NOT NULL REFERENCES knowledge_passages(id),
    revision bigint NOT NULL,
    editor_id uuid NOT NULL REFERENCES principals(id),
    retired boolean NOT NULL DEFAULT false,
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(collection_id,kind,external_key)
);
CREATE INDEX entity_terms ON knowledge_entities USING gin(lookup_terms) WHERE NOT retired;
CREATE INDEX entity_evidence ON knowledge_entities(citation_id);

CREATE TABLE knowledge_relations (
    id uuid PRIMARY KEY,
    collection_id uuid NOT NULL REFERENCES knowledge_collections(id),
    from_id uuid NOT NULL REFERENCES knowledge_entities(id),
    from_revision bigint NOT NULL,
    to_id uuid NOT NULL REFERENCES knowledge_entities(id),
    to_revision bigint NOT NULL,
    kind text NOT NULL,
    verified boolean NOT NULL,
    citation_id uuid NOT NULL REFERENCES knowledge_passages(id),
    revision bigint NOT NULL,
    editor_id uuid NOT NULL REFERENCES principals(id),
    retired boolean NOT NULL DEFAULT false,
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK (from_id <> to_id)
);
CREATE INDEX relation_out ON knowledge_relations(from_id,from_revision) WHERE NOT retired;
CREATE INDEX relation_in ON knowledge_relations(to_id,to_revision) WHERE NOT retired;

CREATE VIEW visible_knowledge_entities AS
SELECT p.principal_id,e.id,e.collection_id,e.external_key,e.kind,e.name,e.aliases,e.lookup_terms,
    e.verified,e.citation_id,e.revision,e.updated_at
FROM knowledge_entities e JOIN readable_passages p ON p.citation_id=e.citation_id
    AND p.collection_id=e.collection_id WHERE NOT e.retired;

CREATE VIEW visible_knowledge_relations AS
SELECT a.principal_id,r.id,r.kind,r.collection_id,r.from_id,r.to_id,r.revision,
       r.verified AND a.verified AND b.verified AS verified,r.citation_id,r.updated_at,
       a.collection_id AS from_collection,b.collection_id AS to_collection,
       a.citation_id AS from_citation,b.citation_id AS to_citation
FROM knowledge_relations r
JOIN visible_knowledge_entities a ON a.id=r.from_id AND a.revision=r.from_revision
JOIN visible_knowledge_entities b ON b.id=r.to_id AND b.revision=r.to_revision AND b.principal_id=a.principal_id
JOIN readable_passages p ON p.citation_id=r.citation_id AND p.collection_id=r.collection_id AND p.principal_id=a.principal_id
WHERE NOT r.retired;

-- A link can bring a second record into a result only when the caller can
-- read all three sources *within the same search scope*. No transitive grants.
CREATE FUNCTION organization_candidates(viewer uuid, term text, selected uuid, allowed uuid[])
RETURNS TABLE(citation uuid, weight integer)
LANGUAGE plpgsql STABLE ROWS 50 AS $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM knowledge_entities e WHERE NOT e.retired
        AND e.lookup_terms @> ARRAY[term]) THEN RETURN; END IF;
    RETURN QUERY
    WITH roots AS MATERIALIZED (
        SELECT e.id,e.citation_id,e.verified FROM visible_knowledge_entities e
        WHERE e.principal_id=viewer AND e.lookup_terms @> ARRAY[term]
          AND (selected IS NULL OR e.collection_id=selected)
          AND (allowed IS NULL OR e.collection_id=ANY(allowed))
        ORDER BY e.verified DESC,e.id LIMIT 50
    ), edges AS MATERIALIZED (
        SELECT r.citation_id, r.verified,
             CASE WHEN r.from_id=e.id THEN r.to_citation ELSE r.from_citation END AS other
        FROM roots e JOIN visible_knowledge_relations r
          ON r.principal_id=viewer AND (r.from_id=e.id OR r.to_id=e.id)
        WHERE (selected IS NULL OR (r.collection_id=selected AND r.from_collection=selected AND r.to_collection=selected))
          AND (allowed IS NULL OR (r.collection_id=ANY(allowed) AND r.from_collection=ANY(allowed) AND r.to_collection=ANY(allowed)))
        ORDER BY r.verified DESC,r.id LIMIT 50
    ), candidates AS (
        SELECT e.citation_id AS id, CASE WHEN e.verified THEN 5 ELSE 4 END AS priority FROM roots e
        UNION ALL SELECT r.citation_id,CASE WHEN r.verified THEN 3 ELSE 2 END FROM edges r
        UNION ALL SELECT r.other,1 FROM edges r
    )
    SELECT c.id,max(c.priority) FROM candidates c GROUP BY c.id
        ORDER BY max(c.priority) DESC,c.id LIMIT 50;
END $$;
