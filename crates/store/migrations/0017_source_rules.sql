CREATE TABLE source_rule_sets (
    seat_id uuid PRIMARY KEY REFERENCES seats(id),
    revision bigint NOT NULL CHECK (revision>0),
    rules jsonb NOT NULL
);
