-- A reporting source has an audit identity only, not a sign-in or a seat.
-- The fingerprint includes the proof kind and configured verification key.
CREATE TABLE IF NOT EXISTS oe_posture_reporters (
    fingerprint text PRIMARY KEY CHECK (length(fingerprint)=64),
    actor_id uuid NOT NULL UNIQUE REFERENCES principals(id) DEFERRABLE INITIALLY DEFERRED
);
