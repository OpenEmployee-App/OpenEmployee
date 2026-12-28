-- API-only employees have no workspace or host. Keep their recovery window
-- distinct from a disabled principal that was never archived.
ALTER TABLE seats ADD COLUMN unbound_archive_until timestamptz
    CHECK (unbound_archive_until IS NULL OR paused);
