-- A private conversation has no seat principal, app grant, lease or timer.
-- Every call is initiated by a currently verified employee. The service
-- retains encrypted exchanges separately from normal company work history.
CREATE TABLE assistant_threads (
    id uuid PRIMARY KEY,
    owner_id uuid NOT NULL REFERENCES principals(id),
    profile_id uuid NOT NULL REFERENCES model_profiles(id),
    team_id uuid REFERENCES teams(id),
    collection_id uuid REFERENCES knowledge_collections(id),
    binding uuid,
    revision bigint NOT NULL DEFAULT 0 CHECK (revision BETWEEN 0 AND 24),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL DEFAULT clock_timestamp()+interval '30 days',
    CHECK ((collection_id IS NULL)=(binding IS NULL))
);
CREATE INDEX assistant_owner ON assistant_threads(owner_id,created_at DESC,id DESC);
CREATE INDEX assistant_expiry ON assistant_threads(expires_at);
CREATE TABLE assistant_turns (
    reservation_id uuid PRIMARY KEY REFERENCES processing_reservations(id),
    thread_id uuid NOT NULL REFERENCES assistant_threads(id) ON DELETE CASCADE,
    session_id uuid NOT NULL,
    position bigint NOT NULL CHECK(position BETWEEN 1 AND 24),
    dependencies jsonb NOT NULL,
    ciphertext bytea,
    opened_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(thread_id,position)
);
ALTER TABLE processing_reservations DROP CONSTRAINT processing_reservations_purpose_check,
    ADD CONSTRAINT processing_reservations_purpose_check CHECK
      (purpose IN ('knowledge','ingestion','onboarding','study','indexing','embedding','rerank','gateway','assistant'));
ALTER TABLE model_calls
    DROP CONSTRAINT model_calls_purpose_check, DROP CONSTRAINT model_calls_processing_check,
    ADD CONSTRAINT model_calls_purpose_check CHECK (purpose IN
      ('task','document','vision','probe','replay','knowledge','ingestion','onboarding','study','indexing','embedding','rerank','worker_embedding','worker_rerank','gateway','assistant')),
    ADD CONSTRAINT model_calls_processing_check CHECK
      ((purpose IN ('knowledge','ingestion','onboarding','study','indexing','embedding','rerank','gateway','assistant'))=(processing_id IS NOT NULL));
