CREATE TABLE company_spend (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    daily_ceiling bigint NOT NULL CHECK (daily_ceiling >= 0)
);

CREATE TABLE seat_spend (
    seat_id uuid PRIMARY KEY REFERENCES seats(id),
    daily_ceiling bigint NOT NULL CHECK (daily_ceiling >= 0),
    priority_reserve bigint NOT NULL CHECK (priority_reserve >= 0),
    reserve_priority smallint NOT NULL CHECK (reserve_priority BETWEEN 1 AND 100)
);

CREATE TABLE model_reservations (
    id uuid PRIMARY KEY,
    task_id uuid NOT NULL REFERENCES tasks(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    profile_id uuid NOT NULL REFERENCES model_profiles(id),
    day date NOT NULL,
    ceiling_micros bigint NOT NULL CHECK (ceiling_micros >= 0),
    reserved_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX model_reservations_daily ON model_reservations(day, seat_id);
CREATE INDEX model_reservations_task ON model_reservations(task_id);
