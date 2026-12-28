-- No vector type or mandatory extension on the ordinary upgrade path.
-- Each pgvector generation creates its own typed table when explicitly configured.
CREATE TABLE knowledge_hybrid_indexes (
    id uuid PRIMARY KEY,
    collection_id uuid NOT NULL REFERENCES knowledge_collections(id),
    created_by uuid NOT NULL REFERENCES principals(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    state text NOT NULL CHECK (state IN ('building','active','retired')),
    configuration jsonb NOT NULL,
    backend_ready boolean NOT NULL DEFAULT false,
    activated_at timestamptz
);
CREATE UNIQUE INDEX knowledge_one_active_search_index
    ON knowledge_hybrid_indexes(collection_id) WHERE state='active';
CREATE INDEX knowledge_search_generation_history ON knowledge_hybrid_indexes(collection_id,created_at DESC);

CREATE TABLE knowledge_indexed_passages (
    generation_id uuid NOT NULL REFERENCES knowledge_hybrid_indexes(id),
    citation_id uuid NOT NULL REFERENCES knowledge_passages(id),
    digest text NOT NULL,
    PRIMARY KEY(generation_id,citation_id)
);
ALTER TABLE processing_reservations DROP CONSTRAINT processing_reservations_purpose_check,
    ADD CONSTRAINT processing_reservations_purpose_check CHECK
    (purpose IN ('knowledge','ingestion','onboarding','study','indexing','embedding','rerank'));
ALTER TABLE model_calls DROP CONSTRAINT model_calls_purpose_check,
    DROP CONSTRAINT model_calls_processing_check,
    ADD CONSTRAINT model_calls_purpose_check CHECK
      (purpose IN ('task','document','vision','probe','replay','knowledge','ingestion','onboarding','study','indexing','embedding','rerank')),
    ADD CONSTRAINT model_calls_processing_check CHECK
      ((purpose IN ('knowledge','ingestion','onboarding','study','indexing','embedding','rerank'))=(processing_id IS NOT NULL));

-- A model dispatch revalidates source access in the same transaction as the meter.
-- No query text, document excerpts or provider credentials are stored here.
CREATE TABLE knowledge_processor_scopes (
    reservation_id uuid PRIMARY KEY REFERENCES processing_reservations(id),
    generation_id uuid NOT NULL REFERENCES knowledge_hybrid_indexes(id),
    collection_generation bigint NOT NULL,
    binding uuid NOT NULL,
    citations uuid[] NOT NULL CHECK(cardinality(citations)<=24)
);
