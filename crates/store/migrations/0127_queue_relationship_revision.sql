-- A move away and back must invalidate the original owner's review.
ALTER TABLE queue_relationships
    ADD COLUMN revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0);
