-- A complete reviewed edition belongs to a seat, not an executor or guest.
-- Superseding an edition never rewrites which instructions informed a write.
CREATE TABLE seat_handbook_versions (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES seats(id),
    revision bigint NOT NULL CHECK(revision>0),
    role_digest text NOT NULL,
    approved_by uuid NOT NULL REFERENCES principals(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    entries jsonb NOT NULL,
    sources jsonb NOT NULL,
    interview_id uuid,
    interview_revision bigint,
    UNIQUE(seat_id,revision),
    CHECK((interview_id IS NULL)=(interview_revision IS NULL)),
    FOREIGN KEY (interview_id,interview_revision) REFERENCES onboarding_revisions(session_id,revision)
);
ALTER TABLE tasks ADD COLUMN plan_handbook uuid REFERENCES seat_handbook_versions(id);
ALTER TABLE attempts ADD COLUMN handbook_version uuid REFERENCES seat_handbook_versions(id);
