-- NULL preserves the per-visit limit on existing registrations. A day is UTC.
ALTER TABLE preview_services ADD COLUMN daily_viewer_seconds integer
    CHECK (daily_viewer_seconds BETWEEN 0 AND 22118400);

-- Reservations include unopened links and are not refunded by a disconnect,
-- replacement or revocation. Preserve them independently of session cleanup.
CREATE TABLE preview_visit_days (
    service_id uuid NOT NULL REFERENCES preview_services(id),
    day date NOT NULL,
    reserved_micros bigint NOT NULL CHECK (reserved_micros BETWEEN 1 AND 22118400000000),
    PRIMARY KEY (service_id, day)
);
