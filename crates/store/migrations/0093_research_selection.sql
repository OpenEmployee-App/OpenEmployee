-- Opaque references retained for the next read-only search result. Their
-- authority still comes from live task dependencies and the reader view.
ALTER TABLE task_research ADD COLUMN kept uuid[] NOT NULL DEFAULT '{}'
    CHECK (cardinality(kept) <= 3 AND array_position(kept, NULL) IS NULL);
