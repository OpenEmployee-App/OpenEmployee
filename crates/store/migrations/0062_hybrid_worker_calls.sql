-- A task call is charged once through the existing seat/company reservation.
CREATE TABLE knowledge_worker_processors (
    reservation_id uuid PRIMARY KEY REFERENCES model_reservations(id),
    index_id uuid NOT NULL REFERENCES knowledge_hybrid_indexes(id),
    principal_id uuid NOT NULL REFERENCES principals(id),
    binding uuid NOT NULL,
    collection_generation bigint NOT NULL,
    lease_generation bigint NOT NULL,
    task_revision bigint NOT NULL,
    policy_revision bigint NOT NULL,
    search_number integer NOT NULL CHECK(search_number BETWEEN 1 AND 12),
    purpose text NOT NULL CHECK(purpose IN ('worker_embedding','worker_rerank')),
    citations uuid[] NOT NULL CHECK(cardinality(citations)<=24)
);

DO $$
DECLARE label text;
BEGIN
    FOR label IN SELECT conname FROM pg_constraint
      WHERE conrelid='model_calls'::regclass AND contype='c'
        AND pg_get_constraintdef(oid) LIKE '%purpose%'
        AND pg_get_constraintdef(oid) LIKE '%reservation_id%'
    LOOP EXECUTE format('ALTER TABLE model_calls DROP CONSTRAINT %I',label); END LOOP;
END $$;
ALTER TABLE model_calls DROP CONSTRAINT model_calls_purpose_check,
    ADD CONSTRAINT model_calls_purpose_check CHECK (purpose IN
      ('task','document','vision','probe','replay','knowledge','ingestion','onboarding','study','indexing','embedding','rerank','worker_embedding','worker_rerank')),
    ADD CONSTRAINT model_calls_task_purpose CHECK
      ((purpose IN ('task','document','vision','worker_embedding','worker_rerank'))=(reservation_id IS NOT NULL));
