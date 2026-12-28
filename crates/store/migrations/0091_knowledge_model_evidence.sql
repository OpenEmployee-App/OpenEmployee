-- The spend ledger names the model, operator and allowed sources. A
-- knowledge call also needs the exact evidence and originating session.
-- Never persist the reader's bearer token, question or passage contents.
CREATE TABLE knowledge_model_evidence (
    reservation_id uuid PRIMARY KEY REFERENCES processing_reservations(id) ON DELETE CASCADE,
    reader_session uuid NOT NULL,
    manifests uuid[] NOT NULL CHECK (cardinality(manifests) BETWEEN 1 AND 3),
    scope_digest text NOT NULL
);
