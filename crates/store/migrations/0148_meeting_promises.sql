-- One reviewed utterance per task, even across visits. Before releasing
-- audio, journal the exact room session and recipient. A missing completion
-- receipt after that point must never make a second dispatch possible.
CREATE TABLE meeting_promises (
    visit_id uuid PRIMARY KEY REFERENCES meeting_visits(id),
    task_id uuid NOT NULL UNIQUE REFERENCES tasks(id),
    commitment_id uuid NOT NULL UNIQUE REFERENCES commitments(id),
    follow_up uuid NOT NULL UNIQUE REFERENCES tasks(id),
    recipient text NOT NULL CHECK (recipient ~ '^[A-Za-z0-9][A-Za-z0-9@._:-]{0,127}$'),
    words text NOT NULL CHECK (words='I will prepare a written update within 24 hours.'),
    approved_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    attempted_at timestamptz,
    room_sid text,
    participant_sid text,
    submitted_at timestamptz,
    CHECK (task_id<>follow_up),
    CHECK ((attempted_at IS NULL)=(room_sid IS NULL)),
    CHECK ((attempted_at IS NULL)=(participant_sid IS NULL)),
    CHECK (submitted_at IS NULL OR attempted_at IS NOT NULL)
);
