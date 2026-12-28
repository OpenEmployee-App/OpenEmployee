-- NULL means the scan was not measured. Keep only two small aggregates;
-- never retain skipped titles, external IDs or provider-supplied reasons.
ALTER TABLE knowledge_sync
    ADD COLUMN skip_progress jsonb CHECK (pg_column_size(skip_progress) <= 1024),
    ADD COLUMN skip_completed jsonb CHECK (pg_column_size(skip_completed) <= 1024);

CREATE TABLE knowledge_skip_receipts (
    collection_id uuid NOT NULL REFERENCES knowledge_sync(collection_id) ON DELETE CASCADE,
    fingerprint bytea NOT NULL CHECK (octet_length(fingerprint) = 32),
    PRIMARY KEY (collection_id, fingerprint)
);

-- Restart, urgent notification, cursor rejection and completion all rotate
-- the scan ID. Keep cleanup atomic with every path, including older pollers.
CREATE FUNCTION rotate_knowledge_skips() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.scan_id IS DISTINCT FROM OLD.scan_id THEN
        IF NEW.completed_at IS DISTINCT FROM OLD.completed_at THEN
            NEW.skip_completed := CASE WHEN (NEW.skip_progress->>'batches')::int = OLD.pages + 1
                                       THEN NEW.skip_progress END;
        END IF;
        NEW.skip_progress := NULL;
    ELSIF NEW.pages <> OLD.pages AND (NEW.skip_progress->>'batches')::int IS DISTINCT FROM NEW.pages THEN
        NEW.skip_progress := NULL;
    END IF;
    IF NEW.skip_progress IS NULL AND OLD.skip_progress IS NOT NULL THEN
        DELETE FROM knowledge_skip_receipts WHERE collection_id = OLD.collection_id;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER knowledge_skip_rotation BEFORE UPDATE OF pages, scan_id ON knowledge_sync
    FOR EACH ROW EXECUTE FUNCTION rotate_knowledge_skips();
