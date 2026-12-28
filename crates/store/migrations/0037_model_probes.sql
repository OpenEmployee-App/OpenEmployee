CREATE TABLE model_probes (
    id uuid PRIMARY KEY,
    profile_id uuid NOT NULL REFERENCES model_profiles(id),
    operator_id uuid NOT NULL REFERENCES principals(id),
    request_key text NOT NULL,
    day date NOT NULL,
    ceiling_micros bigint NOT NULL CHECK (ceiling_micros >= 0),
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    completed_at timestamptz,
    results jsonb,
    UNIQUE(operator_id,profile_id,request_key)
);
CREATE INDEX model_probe_daily ON model_probes(day);
CREATE INDEX model_probe_history ON model_probes(profile_id, started_at DESC);
