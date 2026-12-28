-- Study belongs to an agent principal. It has no originating human task and
-- cannot consume a human's delegated credentials or priority reserve.
ALTER TABLE processing_reservations DROP CONSTRAINT processing_reservations_purpose_check,
    ADD COLUMN seat_id uuid REFERENCES seats(id),
    ADD CONSTRAINT processing_reservations_purpose_check CHECK (purpose IN ('knowledge','ingestion','onboarding','study')),
    ADD CHECK ((purpose='study') = (seat_id IS NOT NULL));
CREATE INDEX processing_per_seat ON processing_reservations(seat_id,day) WHERE seat_id IS NOT NULL;

-- 0050 inherited auto-generated names for the purpose constraints. Select
-- by dependent columns so this also upgrades databases with renamed checks.
DO $$
DECLARE label text;
BEGIN
    FOR label IN SELECT conname FROM pg_constraint
      WHERE conrelid='model_calls'::regclass AND contype='c'
      AND pg_get_constraintdef(oid) LIKE '%purpose%' AND pg_get_constraintdef(oid) LIKE '%onboarding%'
    LOOP EXECUTE format('ALTER TABLE model_calls DROP CONSTRAINT %I',label); END LOOP;
END $$;
ALTER TABLE model_calls
    ADD CONSTRAINT model_calls_purpose_check CHECK (purpose IN ('task','document','vision','probe','replay','knowledge','ingestion','onboarding','study')),
    ADD CONSTRAINT model_calls_processing_check CHECK ((purpose IN ('knowledge','ingestion','onboarding','study'))=(processing_id IS NOT NULL));

CREATE VIEW worker_model_reservations AS
    SELECT day,seat_id,ceiling_micros FROM model_reservations
    UNION ALL SELECT day,seat_id,ceiling_micros FROM processing_reservations WHERE seat_id IS NOT NULL;

CREATE TABLE seat_study_settings (
    seat_id uuid PRIMARY KEY REFERENCES seats(id),
    role_digest text NOT NULL,
    revision bigint NOT NULL CHECK(revision>0),
    enabled boolean NOT NULL,
    policy jsonb NOT NULL,
    configured_by uuid NOT NULL REFERENCES principals(id),
    next_scan timestamptz NOT NULL DEFAULT clock_timestamp(),
    cycle bigint NOT NULL DEFAULT 0
);
CREATE INDEX study_due ON seat_study_settings(next_scan,seat_id) WHERE enabled;
CREATE TABLE seat_studies (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES seats(id),
    revision bigint NOT NULL,
    policy_revision bigint NOT NULL,
    handbook_revision bigint NOT NULL,
    role_digest text NOT NULL,
    day date NOT NULL,
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    state text NOT NULL CHECK(state IN ('reading','no_evidence','blocked','interrupted','unavailable','proposed','accepted','dismissed')),
    topic_index integer NOT NULL,
    reservation_id uuid UNIQUE REFERENCES processing_reservations(id),
    sources jsonb NOT NULL,
    proposal jsonb,
    CHECK ((state IN ('proposed','accepted','dismissed'))=(proposal IS NOT NULL))
);
CREATE INDEX study_history ON seat_studies(seat_id,day,started_at DESC);
ALTER TABLE seat_handbook_versions ADD COLUMN from_study boolean NOT NULL DEFAULT false;
