-- Numbers and project keys are addresses; they can later name another issue.
-- A first post-upgrade read cannot identify the issue approved before upgrade.
ALTER TABLE tracker_links
    ADD COLUMN upstream_id text CHECK (octet_length(upstream_id) BETWEEN 1 AND 192),
    ADD COLUMN duplicate_identity boolean NOT NULL DEFAULT false,
    ADD COLUMN requires_identity_review boolean NOT NULL DEFAULT false,
    DROP CONSTRAINT tracker_links_last_failure_check,
    ADD CONSTRAINT tracker_links_last_failure_check CHECK (last_failure IN
      ('throttled','unavailable','unauthorized','invalid_response','missing','configuration',
       'issue_identity_changed','issue_already_linked'));

UPDATE tracker_links SET synced_at=NULL, revision=revision+1,
    suspended=true, requires_identity_review=true,
    next_sync_at=CASE WHEN failures=0 THEN clock_timestamp() ELSE next_sync_at END;

-- A second alias must remember the conflict even if that key is recycled.
CREATE UNIQUE INDEX one_task_per_tracker_issue ON tracker_links(connection_id, upstream_id)
    WHERE NOT duplicate_identity;
ALTER TABLE tracker_links ADD CONSTRAINT tracker_requires_identity
    CHECK ((synced_at IS NULL OR (upstream_id IS NOT NULL AND NOT duplicate_identity))
       AND (NOT requires_identity_review OR (upstream_id IS NULL AND suspended)));
