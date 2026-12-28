ALTER TABLE workspace_code_jobs ADD COLUMN package_ids uuid[] NOT NULL DEFAULT '{}'
    CHECK (cardinality(package_ids) <= 8);
CREATE INDEX workspace_pending_packages ON workspace_code_jobs USING gin(package_ids)
    WHERE state='queued';
