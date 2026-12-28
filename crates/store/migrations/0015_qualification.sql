ALTER TABLE attempts ADD COLUMN run_scope text;
ALTER TABLE attempts ADD COLUMN model_id uuid REFERENCES model_profiles(id);

CREATE TABLE qualification_reports (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES seats(id),
    created_by uuid NOT NULL REFERENCES principals(id),
    scope text NOT NULL,
    configuration jsonb NOT NULL,
    requirements jsonb NOT NULL,
    minimum_days integer NOT NULL CHECK (minimum_days BETWEEN 1 AND 366),
    maximum_intervention_minutes integer NOT NULL CHECK (maximum_intervention_minutes >= 0),
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    ended_at timestamptz,
    result jsonb
);
