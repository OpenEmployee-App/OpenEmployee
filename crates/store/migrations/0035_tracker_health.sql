ALTER TABLE tracker_links
    ADD COLUMN failures integer NOT NULL DEFAULT 0 CHECK (failures>=0),
    ADD COLUMN last_failure text CHECK (last_failure IN
      ('throttled','unavailable','unauthorized','invalid_response','missing','configuration')),
    ADD COLUMN last_failed_at timestamptz;
ALTER TABLE connections ADD COLUMN tracker_retry_at timestamptz;
