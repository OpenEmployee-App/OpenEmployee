ALTER TABLE model_replay_checks ADD COLUMN suite jsonb;
ALTER TABLE seats ADD COLUMN auto_promote_skills boolean NOT NULL DEFAULT false;
ALTER TABLE tasks ADD COLUMN plan_skills uuid[] NOT NULL DEFAULT '{}';
ALTER TABLE attempts ADD COLUMN skill_versions uuid[] NOT NULL DEFAULT '{}';

CREATE TABLE seat_skill_versions (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES seats(id),
    task_id uuid NOT NULL REFERENCES tasks(id),
    role_digest text NOT NULL,
    name text NOT NULL,
    duty text NOT NULL,
    method text NOT NULL,
    attempt_id uuid REFERENCES receipts(attempt_id),
    feedback_id uuid REFERENCES task_feedback(id),
    proposed_by uuid NOT NULL REFERENCES principals(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((attempt_id IS NULL) <> (feedback_id IS NULL)),
    UNIQUE (seat_id,name,id)
);
CREATE INDEX seat_skill_history ON seat_skill_versions(seat_id,created_at DESC,id DESC);

CREATE TABLE seat_skill_checks (
    skill_id uuid NOT NULL REFERENCES seat_skill_versions(id),
    model_id uuid NOT NULL REFERENCES model_profiles(id),
    suite_digest text NOT NULL,
    verified_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (skill_id,model_id)
);

CREATE TABLE seat_skill_heads (
    seat_id uuid NOT NULL REFERENCES seats(id),
    name text NOT NULL,
    version uuid NOT NULL,
    PRIMARY KEY (seat_id,name),
    FOREIGN KEY (seat_id,name,version) REFERENCES seat_skill_versions(seat_id,name,id)
);
