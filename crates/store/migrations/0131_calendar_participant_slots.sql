-- Reserve the same instant across organizers, calendar connections and
-- providers. The participant keys are internal equality keys, not identities.
CREATE TABLE calendar_participant_slots (
    attempt_id uuid NOT NULL REFERENCES attempts DEFERRABLE INITIALLY DEFERRED,
    participant bytea NOT NULL CHECK (octet_length(participant)=32),
    occupied tstzrange NOT NULL CHECK (NOT isempty(occupied)
        AND lower_inc(occupied) AND NOT upper_inc(occupied)
        AND NOT lower_inf(occupied) AND NOT upper_inf(occupied)),
    inherited boolean NOT NULL DEFAULT false,
    PRIMARY KEY (attempt_id,participant),
    EXCLUDE USING gist (participant WITH =, occupied WITH &&) WHERE (NOT inherited)
);

-- Older dispatchers could already double-book a guest. Keep each independent
-- hold rather than rejecting the upgrade or erasing one of the attempts.
-- A later verified reinstatement is also an observed fact, not a new permit.
CREATE INDEX inherited_calendar_slots ON calendar_participant_slots
    USING gist (participant,occupied) WHERE inherited;
WITH latest AS MATERIALIZED (
    SELECT DISTINCT ON (r.evidence->>'invitation_attempt')
        r.evidence->>'invitation_attempt' AS original, r.evidence->>'status' AS status
    FROM receipts r JOIN attempts a ON a.id=r.attempt_id
    JOIN proposals p ON p.id=a.proposal_id
    WHERE p.effect->>'capability'='calendar.event.cancellation_status'
      AND a.outcome='verified' AND r.verified
      AND r.evidence->>'attempt'=a.id::text
      AND r.evidence->>'invitation_attempt'=p.effect->'arguments'->'previous'->>'attempt'
    ORDER BY r.evidence->>'invitation_attempt',r.recorded_at DESC,a.id DESC
), active AS MATERIALIZED (
    SELECT a.id,a.resource,p.effect->'arguments' AS args
    FROM attempts a JOIN proposals p ON p.id=a.proposal_id
    JOIN commitments c ON c.id=a.id AND c.seat_id=a.seat_id
    WHERE a.outcome IN ('dispatching','uncertain','verified')
      AND p.effect->>'capability' IN ('calendar.event.create','calendar.event.reschedule')
      AND NOT EXISTS (
          SELECT FROM latest WHERE latest.original=a.id::text AND latest.status='cancelled'
      )
      AND NOT EXISTS (
          SELECT FROM receipts r JOIN attempts moved ON moved.id=r.attempt_id
          JOIN proposals change ON change.id=moved.proposal_id
          WHERE r.verified AND moved.outcome='verified'
            AND change.effect->>'capability'='calendar.event.reschedule'
            AND r.evidence->'previous'->>'attempt'=a.id::text
      )
)
INSERT INTO calendar_participant_slots (attempt_id,participant,occupied,inherited)
SELECT a.id,sha256(convert_to(address,'UTF8')),
    tstzrange((args->>'start')::timestamptz,(args->>'end')::timestamptz,'[)'),true
FROM active a
CROSS JOIN LATERAL jsonb_array_elements_text(
    jsonb_build_array(a.resource) || (a.args->'attendees')
) AS guests(address)
WHERE (a.args->>'end')::timestamptz>statement_timestamp();
