-- A hint, not a completeness claim: UUID order differs from arrival order.
-- Isolate progress updates from generation and grant locks held at dispatch.
CREATE TABLE knowledge_index_positions (
    generation_id uuid PRIMARY KEY REFERENCES knowledge_hybrid_indexes(id) ON DELETE CASCADE,
    last_citation uuid NOT NULL
);
