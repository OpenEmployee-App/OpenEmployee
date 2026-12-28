-- Human search, role interviews and ingestion have no task or seat. Keep the
-- same company lock, per-request ceilings and single-use dispatch journal.
CREATE TABLE processing_reservations (
    id uuid PRIMARY KEY,
    profile_id uuid NOT NULL REFERENCES model_profiles(id),
    operator_id uuid NOT NULL REFERENCES principals(id),
    team_id uuid REFERENCES teams(id),
    request_id uuid NOT NULL,
    purpose text NOT NULL CHECK (purpose IN ('knowledge','ingestion','onboarding')),
    sources text[] NOT NULL,
    day date NOT NULL,
    ceiling_micros bigint NOT NULL CHECK (ceiling_micros >= 0),
    reserved_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (operator_id, purpose, request_id),
    CHECK (purpose <> 'onboarding' OR team_id IS NOT NULL)
);
CREATE INDEX processing_daily ON processing_reservations(day,team_id);

ALTER TABLE model_calls DROP CONSTRAINT model_calls_purpose_check,
    ADD COLUMN processing_id uuid UNIQUE REFERENCES processing_reservations(id),
    ADD CHECK (purpose IN ('task','document','vision','probe','replay','knowledge','ingestion','onboarding')),
    ADD CHECK ((purpose IN ('knowledge','ingestion','onboarding')) = (processing_id IS NOT NULL));

CREATE VIEW company_model_reservations AS
    SELECT day, ceiling_micros, 'task' AS kind FROM model_reservations
    UNION ALL SELECT day, ceiling_micros, 'probe' FROM model_probes
    UNION ALL SELECT day, ceiling_micros, 'processing' FROM processing_reservations;
