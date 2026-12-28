-- A reaction is metadata on the original query. Its expiry and deletion
-- follow that record. No phrase, result text or free-form note is copied.
ALTER TABLE knowledge_queries
    ADD COLUMN feedback text CHECK (
        feedback IN ('helpful', 'incomplete', 'irrelevant', 'outdated')
        AND (hits > 0 OR feedback = 'incomplete')
    ),
    ADD COLUMN feedback_revision bigint NOT NULL DEFAULT 0 CHECK (feedback_revision >= 0);
