ALTER TABLE github_pull_reviews
    ADD COLUMN security_state text NOT NULL DEFAULT 'pending'
        CHECK (security_state IN ('pending','complete','manual','unavailable')),
    ADD COLUMN security_head text,
    ADD COLUMN security_report jsonb,
    ADD COLUMN security_checked_at timestamptz,
    ADD CHECK (security_head IS NULL OR security_head ~ '^[0-9a-f]{40}$'),
    ADD CHECK (security_state<>'complete' OR
        (security_report IS NOT NULL AND security_head IS NOT NULL AND security_checked_at IS NOT NULL));

ALTER TABLE processing_reservations
    DROP CONSTRAINT processing_reservations_purpose_check,
    ADD CONSTRAINT processing_reservations_purpose_check CHECK
      (purpose IN ('knowledge','ingestion','onboarding','study','indexing','embedding','rerank','gateway','assistant','media_index','media_query','security_review')),
    ADD COLUMN review_watch_id uuid,
    ADD COLUMN review_number integer,
    ADD COLUMN review_head text,
    ADD COLUMN review_generation bigint,
    ADD COLUMN review_lease uuid,
    ADD CONSTRAINT processing_pull_review_fk FOREIGN KEY (review_watch_id,review_number)
      REFERENCES github_pull_reviews(watch_id,number) ON DELETE CASCADE,
    ADD CONSTRAINT processing_pull_review_fields CHECK
      ((purpose='security_review') =
       (review_watch_id IS NOT NULL AND review_number IS NOT NULL AND review_number>0
        AND review_head IS NOT NULL AND review_head ~ '^[0-9a-f]{40}$'
        AND review_generation IS NOT NULL AND review_generation>0
        AND review_lease IS NOT NULL));

DO $$
DECLARE label text;
BEGIN
    FOR label IN SELECT conname FROM pg_constraint
      WHERE conrelid='processing_reservations'::regclass AND contype='c'
        AND pg_get_constraintdef(oid) LIKE '%seat_id%'
        AND pg_get_constraintdef(oid) LIKE '%study%'
    LOOP EXECUTE format('ALTER TABLE processing_reservations DROP CONSTRAINT %I',label); END LOOP;
END $$;
ALTER TABLE processing_reservations ADD CONSTRAINT processing_seat_scope CHECK
  ((purpose IN ('study','security_review'))=(seat_id IS NOT NULL));

ALTER TABLE model_calls
    DROP CONSTRAINT model_calls_purpose_check,
    DROP CONSTRAINT model_calls_processing_check,
    ADD CONSTRAINT model_calls_purpose_check CHECK (purpose IN
      ('task','document','vision','probe','replay','knowledge','ingestion','onboarding','study','indexing','embedding','rerank','worker_embedding','worker_rerank','gateway','assistant','media_index','media_query','security_review')),
    ADD CONSTRAINT model_calls_processing_check CHECK
      ((purpose IN ('knowledge','ingestion','onboarding','study','indexing','embedding','rerank','gateway','assistant','media_index','media_query','security_review'))=(processing_id IS NOT NULL));
