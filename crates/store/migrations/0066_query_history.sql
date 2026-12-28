-- Existing metadata is not rewritten or backfilled with content. The
-- installation starts with no capture, no actor disclosure and no exports.
CREATE TABLE query_history_policy (
    singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
    revision bigint NOT NULL DEFAULT 0,
    capture_collections uuid[] NOT NULL DEFAULT '{}',
    show_identity boolean NOT NULL DEFAULT false,
    operator_content boolean NOT NULL DEFAULT false,
    allow_export boolean NOT NULL DEFAULT false,
    retention_days integer CHECK(retention_days BETWEEN 1 AND 3650),
    content_days integer NOT NULL DEFAULT 7 CHECK(content_days BETWEEN 1 AND 90)
);
INSERT INTO query_history_policy DEFAULT VALUES;
ALTER TABLE knowledge_queries ADD COLUMN expires_at timestamptz;
CREATE INDEX knowledge_queries_window ON knowledge_queries(at DESC,id DESC);
CREATE INDEX knowledge_queries_expiry ON knowledge_queries(expires_at,id) WHERE expires_at IS NOT NULL;
CREATE TABLE saved_searches (
    query_id uuid PRIMARY KEY REFERENCES knowledge_queries(id) ON DELETE CASCADE,
    source_binding uuid NOT NULL,
    text_value text NOT NULL CHECK(length(text_value) BETWEEN 1 AND 256),
    citations uuid[] NOT NULL CHECK(cardinality(citations) BETWEEN 1 AND 50),
    expires_at timestamptz NOT NULL
);
CREATE INDEX saved_search_expiry ON saved_searches(expires_at,query_id);

-- A stored phrase does not confer access to its result set. Recheck both
-- parties even when a local administrator opens or exports the history.
CREATE FUNCTION visible_search_text(search uuid, viewer uuid) RETURNS text
LANGUAGE sql STABLE AS $$
    SELECT c.text_value FROM knowledge_queries q JOIN saved_searches c ON c.query_id=q.id
    JOIN query_history_policy y ON y.singleton
    JOIN knowledge_collections s ON s.id=q.collection_id AND s.origin='published' AND NOT s.paused
    WHERE q.id=search AND c.expires_at>statement_timestamp()
      AND (q.expires_at IS NULL OR q.expires_at>statement_timestamp())
      AND q.collection_id=ANY(y.capture_collections)
      AND (q.principal_id=viewer OR y.operator_content)
      AND NOT EXISTS (SELECT 1 FROM unnest(c.citations) AS ref(id) WHERE
          NOT EXISTS(SELECT 1 FROM readable_passages p WHERE p.citation_id=ref.id
              AND p.collection_id=s.id AND p.principal_id=q.principal_id AND p.binding=c.source_binding)
          OR NOT EXISTS(SELECT 1 FROM readable_passages p WHERE p.citation_id=ref.id
              AND p.collection_id=s.id AND p.principal_id=viewer))
$$;
