-- External clients are never principals, sessions, seats or delegated humans.
-- Keys can be rotated without resetting the service's limits or retry ledger.
CREATE TABLE gateway_services (
    id uuid PRIMARY KEY,
    label text NOT NULL CHECK (length(label) BETWEEN 1 AND 160),
    team_id uuid REFERENCES teams(id),
    created_by uuid NOT NULL REFERENCES principals(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    requests_per_minute integer NOT NULL CHECK (requests_per_minute BETWEEN 1 AND 60000),
    daily_ceiling bigint NOT NULL CHECK (daily_ceiling BETWEEN 0 AND 1000000000000),
    daily_tokens bigint NOT NULL CHECK (daily_tokens BETWEEN 1 AND 1000000000000),
    max_output_tokens integer NOT NULL CHECK (max_output_tokens BETWEEN 1 AND 131072)
);
CREATE TABLE gateway_models (
    service_id uuid REFERENCES gateway_services(id),
    alias text NOT NULL,
    profile_id uuid NOT NULL REFERENCES model_profiles(id),
    operation text NOT NULL CHECK (operation IN ('chat','embeddings')),
    PRIMARY KEY(service_id,alias),
    UNIQUE(service_id,alias,profile_id)
);
CREATE TABLE gateway_keys (
    id uuid PRIMARY KEY,
    service_id uuid NOT NULL REFERENCES gateway_services(id),
    digest bytea NOT NULL UNIQUE CHECK (octet_length(digest)=32),
    issued_by uuid NOT NULL REFERENCES principals(id),
    issued_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    last_used timestamptz,
    UNIQUE(service_id,id)
);

-- Keep gateway reservations under the same company spend lock and usage
-- ledger. A billing team scopes profile selection, not worker task access.
ALTER TABLE processing_reservations
    DROP CONSTRAINT processing_reservations_purpose_check,
    ALTER COLUMN operator_id DROP NOT NULL,
    ADD COLUMN gateway_service uuid,
    ADD COLUMN gateway_key uuid,
    ADD COLUMN gateway_alias text,
    ADD COLUMN gateway_tokens bigint,
    ADD CONSTRAINT processing_reservations_purpose_check CHECK
      (purpose IN ('knowledge','ingestion','onboarding','study','indexing','embedding','rerank','gateway')),
    ADD CHECK ((purpose='gateway')=(operator_id IS NULL)),
    ADD CHECK ((purpose='gateway')=(gateway_service IS NOT NULL)),
    ADD CHECK ((purpose='gateway')=(gateway_key IS NOT NULL)),
    ADD CHECK ((purpose='gateway')=(gateway_alias IS NOT NULL)),
    ADD CHECK ((purpose='gateway')=(gateway_tokens IS NOT NULL)),
    ADD CHECK (gateway_tokens>0),
    ADD CHECK (purpose<>'gateway' OR team_id IS NULL),
    ADD FOREIGN KEY(gateway_service,gateway_key) REFERENCES gateway_keys(service_id,id),
    ADD FOREIGN KEY(gateway_service,gateway_alias,profile_id) REFERENCES gateway_models(service_id,alias,profile_id);
CREATE UNIQUE INDEX gateway_idempotency ON processing_reservations(gateway_service,request_id)
    WHERE gateway_service IS NOT NULL;
CREATE INDEX gateway_daily ON processing_reservations(gateway_service,day,reserved_at)
    WHERE gateway_service IS NOT NULL;
ALTER TABLE model_calls
    DROP CONSTRAINT model_calls_purpose_check, DROP CONSTRAINT model_calls_processing_check,
    ADD CONSTRAINT model_calls_purpose_check CHECK (purpose IN
      ('task','document','vision','probe','replay','knowledge','ingestion','onboarding','study','indexing','embedding','rerank','worker_embedding','worker_rerank','gateway')),
    ADD CONSTRAINT model_calls_processing_check CHECK
      ((purpose IN ('knowledge','ingestion','onboarding','study','indexing','embedding','rerank','gateway'))=(processing_id IS NOT NULL));
