-- Preserve existing snapshots and separate task preferences on ordinary upgrades.
ALTER TABLE installation_activity
    ADD COLUMN enabled boolean NOT NULL DEFAULT true,
    ADD COLUMN consent_required boolean NOT NULL DEFAULT false,
    ADD COLUMN withheld_through date;

ALTER TABLE installation_activity ADD CONSTRAINT no_disabled_activity
    CHECK (enabled OR (usage_since IS NULL AND report_id IS NULL AND
        attempts=0 AND next_attempt_at IS NULL AND delivered_at IS NULL));
