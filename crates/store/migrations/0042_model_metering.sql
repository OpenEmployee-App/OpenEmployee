-- Rates are immutable. Changing a price never reprices a completed call or a
-- request already in flight. A null rate card clears the fallback estimate.
CREATE TABLE model_rate_versions (
    id bigserial PRIMARY KEY,
    profile_id uuid NOT NULL REFERENCES model_profiles(id),
    rates jsonb,
    author uuid NOT NULL REFERENCES principals(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX model_rate_current ON model_rate_versions(profile_id, id DESC);

-- One row per attempted request. Keep work content, URLs, server error
-- strings, user identifiers and provider payloads out of usage analytics.
CREATE TABLE model_calls (
    id uuid PRIMARY KEY,
    profile_id uuid NOT NULL REFERENCES model_profiles(id),
    rate_id bigint REFERENCES model_rate_versions(id),
    reservation_id uuid UNIQUE REFERENCES model_reservations(id),
    probe_id uuid REFERENCES model_probes(id),
    probe_slot smallint,
    purpose text NOT NULL CHECK (purpose IN ('task','document','vision','probe','replay')),
    day date NOT NULL,
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at timestamptz,
    status text NOT NULL DEFAULT 'pending'
        CHECK(status IN ('pending','success','invalid','unavailable','rejected')),
    latency_ms bigint CHECK (latency_ms >= 0),
    input_tokens bigint CHECK (input_tokens >= 0),
    output_tokens bigint CHECK (output_tokens >= 0),
    cached_tokens bigint CHECK (cached_tokens BETWEEN 0 AND input_tokens),
    reasoning_tokens bigint CHECK (reasoning_tokens BETWEEN 0 AND output_tokens),
    cost_nanos bigint CHECK (cost_nanos >= 0),
    cost_source text CHECK (cost_source IN ('reported','estimate','free')),
    CHECK ((cost_nanos IS NULL) = (cost_source IS NULL)),
    CHECK ((input_tokens IS NULL) = (output_tokens IS NULL)),
    CHECK ((status='pending') = (finished_at IS NULL)),
    CHECK ((purpose IN ('task','document','vision')) = (reservation_id IS NOT NULL)),
    CHECK ((purpose='probe') = (probe_id IS NOT NULL)),
    CHECK ((probe_id IS NULL) = (probe_slot IS NULL)),
    CHECK (probe_slot BETWEEN 0 AND 3),
    UNIQUE(probe_id,probe_slot)
);
CREATE INDEX model_calls_by_day ON model_calls(day,profile_id);
CREATE INDEX model_calls_recent ON model_calls(started_at DESC,id DESC);
