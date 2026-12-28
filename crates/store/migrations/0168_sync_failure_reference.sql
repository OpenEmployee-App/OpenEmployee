-- Collection owners can correlate a failed recheck with its local record.
-- Never persist the provider's error payload, URL, or reader credentials here.
ALTER TABLE knowledge_sync
    ADD COLUMN failed_at timestamptz,
    ADD COLUMN failed_object_id uuid REFERENCES knowledge_objects(id) ON DELETE SET NULL,
    ADD CONSTRAINT sync_failure_reference CHECK (failed_object_id IS NULL OR failed_at IS NOT NULL);
