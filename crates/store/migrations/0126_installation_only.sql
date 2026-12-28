-- 0099 required all four snapshot fields together. The daily envelope can
-- now exist without its optional pair of workforce counts.
ALTER TABLE installation_activity
    DROP CONSTRAINT installation_activity_check2,
    DROP CONSTRAINT no_disabled_activity;
ALTER TABLE installation_activity RENAME COLUMN enabled TO include_counts;
ALTER TABLE installation_activity
    ADD CONSTRAINT activity_envelope_pair
        CHECK ((report_day IS NULL) = (report_id IS NULL)),
    ADD CONSTRAINT activity_workforce_pair
        CHECK ((humans IS NULL) = (agents IS NULL) AND
               (humans IS NULL OR (include_counts AND report_id IS NOT NULL))),
    ADD CONSTRAINT activity_usage_requires_counts
        CHECK ((include_counts OR usage_since IS NULL) AND
               (tasks_created IS NULL OR humans IS NOT NULL));
