-- Registration is inert until an independent issuer has confirmed the
-- reviewed identity. An upstream account may serve multiple subjects;
-- each registration retains its own immutable generations.
CREATE TABLE IF NOT EXISTS oe_workload_enrollments (
    registration_id uuid NOT NULL REFERENCES oe_workload_bindings(id),
    generation bigint NOT NULL CHECK (generation > 0),
    account_id uuid NOT NULL,
    verifier_sha256 text NOT NULL CHECK (length(verifier_sha256)=64),
    registration_digest text NOT NULL CHECK (length(registration_digest)=64),
    enrolled_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    retired_at timestamptz,
    PRIMARY KEY(registration_id, generation)
);
CREATE UNIQUE INDEX IF NOT EXISTS oe_workload_current
    ON oe_workload_enrollments(registration_id) WHERE retired_at IS NULL;

-- Never persist a credential, signed assertion or provider response. A
-- missing reply leaves possible external exposure until expiry or withdrawal.
CREATE TABLE IF NOT EXISTS oe_workload_issuance (
    id uuid PRIMARY KEY,
    registration_id uuid NOT NULL,
    generation bigint NOT NULL,
    request_sha256 text NOT NULL CHECK (length(request_sha256)=64),
    requested_at timestamptz NOT NULL,
    valid_until timestamptz NOT NULL,
    state text NOT NULL CHECK (state IN ('pending','issued','used','withheld')),
    confirmed_withdrawal_at timestamptz,
    FOREIGN KEY(registration_id,generation)
        REFERENCES oe_workload_enrollments(registration_id,generation),
    CHECK (valid_until > requested_at AND valid_until <= requested_at + interval '5 minutes')
);
CREATE INDEX IF NOT EXISTS oe_workload_unresolved
    ON oe_workload_issuance(registration_id,valid_until)
    WHERE confirmed_withdrawal_at IS NULL;

-- A restricted executor need only know which direct routes are closed.
-- Include registrations predating this install and locally withdrawn ones.
CREATE OR REPLACE VIEW public.oe_managed_source_guards AS
    SELECT DISTINCT seat_id, 'chat.channel.read'::text AS capability
      FROM public.oe_workload_bindings;
