-- The original upload and normalized samples never enter Postgres.
CREATE TABLE knowledge_media_config (
    id uuid PRIMARY KEY,
    collection_id uuid NOT NULL REFERENCES knowledge_collections(id),
    created_by uuid NOT NULL REFERENCES principals(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    disabled_at timestamptz,
    profile_id uuid NOT NULL REFERENCES model_profiles(id),
    team_id uuid REFERENCES teams(id),
    model_revision text NOT NULL,
    dimensions integer NOT NULL CHECK(dimensions BETWEEN 2 AND 4096)
);
CREATE UNIQUE INDEX one_media_config ON knowledge_media_config(collection_id) WHERE disabled_at IS NULL;
CREATE TABLE knowledge_media_calls (
    reservation_id uuid PRIMARY KEY REFERENCES processing_reservations(id),
    config_id uuid NOT NULL REFERENCES knowledge_media_config(id),
    binding uuid NOT NULL,
    generation bigint NOT NULL,
    reader_session uuid NOT NULL,
    media_type text NOT NULL CHECK(media_type IN ('text','image','audio','video','pdf')),
    -- Audit the exact file authorized for indexing. Never fingerprint a private query.
    source_sha256 text,
    external_id text,
    expected_revision bigint,
    CHECK ((source_sha256 IS NULL)=(external_id IS NULL) AND (source_sha256 IS NULL)=(expected_revision IS NULL)),
    consent_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE knowledge_media_reviews (
    id uuid PRIMARY KEY REFERENCES knowledge_media_calls(reservation_id),
    digest text NOT NULL,
    payload jsonb,
    embeddings jsonb,
    expires_at timestamptz NOT NULL DEFAULT clock_timestamp()+interval '24 hours',
    publication jsonb,
    CHECK((publication IS NULL)=(payload IS NOT NULL)),
    CHECK((publication IS NULL)=(embeddings IS NOT NULL))
);
CREATE INDEX media_expiry ON knowledge_media_reviews(expires_at);
CREATE TABLE knowledge_media_segments (
    citation_id uuid PRIMARY KEY REFERENCES knowledge_passages(id),
    config_id uuid NOT NULL REFERENCES knowledge_media_config(id),
    source_sha256 text NOT NULL,
    projection_sha256 text NOT NULL,
    locator jsonb NOT NULL,
    embedding real[] NOT NULL CHECK(cardinality(embedding) BETWEEN 2 AND 4096)
);
CREATE INDEX media_candidates ON knowledge_media_segments(config_id,citation_id);
ALTER TABLE processing_reservations DROP CONSTRAINT processing_reservations_purpose_check,
    ADD CONSTRAINT processing_reservations_purpose_check CHECK
      (purpose IN ('knowledge','ingestion','onboarding','study','indexing','embedding','rerank','gateway','assistant','media_index','media_query'));
ALTER TABLE model_calls
    DROP CONSTRAINT model_calls_purpose_check, DROP CONSTRAINT model_calls_processing_check,
    ADD CONSTRAINT model_calls_purpose_check CHECK (purpose IN
      ('task','document','vision','probe','replay','knowledge','ingestion','onboarding','study','indexing','embedding','rerank','worker_embedding','worker_rerank','gateway','assistant','media_index','media_query')),
    ADD CONSTRAINT model_calls_processing_check CHECK
      ((purpose IN ('knowledge','ingestion','onboarding','study','indexing','embedding','rerank','gateway','assistant','media_index','media_query'))=(processing_id IS NOT NULL));
