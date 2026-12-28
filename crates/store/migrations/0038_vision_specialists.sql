CREATE TABLE vision_specialists (
    seat_id uuid PRIMARY KEY REFERENCES seats(id),
    model_id uuid NOT NULL REFERENCES model_profiles(id),
    assigned_by uuid NOT NULL REFERENCES principals(id),
    configured_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
ALTER TABLE document_reviews ADD COLUMN specialist_id uuid REFERENCES model_profiles(id);
